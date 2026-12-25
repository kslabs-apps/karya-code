---
type: Specification
title: Connected Computers
description: Two computers of one person in the same network share threads without a cloud. The program, pairing, sync, who may write, commands on the other computer, threats, dependencies, and what the owner decides.
tags: [extension, sync, security, pairing, tls, ledger, macos, windows]
---

# Connected Computers

**Being built since 2026-12-20; not in a release.** Decision: D71; the questions at the end were approved as recommended on 2026-12-20, commands on the other computer only for a later release. The person turns it on; it is off by default; no cloud. Marked **?**: not proven yet.

## A program of its own

`karya-connected` (`crates/ks-code-connected`), a workspace member but no default member. The person installs it. It holds the network, TLS and pairing. It **never gets the ledger's key, a model's key or a provider's sign-in**.

| | Does |
|---|---|
| `karya-connected` | listens or connects, pairs, checks the other side, carries messages. JSON lines over its input and output, as the [log helper](logs.md). It ends with the app |
| The app | reads and writes the ledger, decides what is shared and who may write, asks the person, runs commands |

Off or not installed: no program, port, timer or replica in memory. The app reads one word in `settings.toml` that it reads anyway. On: the program starts after the window has drawn. The code in the app for replicas, leases and the page in Settings is there also when off, but not run (estimate 0.2 to 0.4 MB, not measured).

It works only while Karya Code runs on both computers.

## The connection

- **Who listens:** normally the Mac listens and Windows connects. Then macOS asks nothing ([permissions](#permissions-and-firewall)) and Windows needs no inbound rule. One connection carries both directions. Either side can be told to listen.
- **Finding:** the person types the address or the name (`name.local`) that the other computer shows. The last address is kept. Finding by itself (mDNS) is not in the first version. Whether Windows finds the Mac by `name.local`: **?**
- **Where:** only private, link-local and loopback addresses, on both sides. A VPN with private addresses counts as one, so the address is no protection; the keys are.
- **TLS 1.3 only,** both sides with an Ed25519 key. rustls takes raw public keys (RFC 7250), so there is no certificate, no name, no expiry date and no need for a right clock. No resumption, no early data. Each side accepts exactly the key it pinned. Any other is cut off in the handshake, except while the pairing window is open.
- **The private key** is made on the computer, kept encrypted with the ledger's key as the [keys of models](encryption.md#keys-of-models) are, and handed to the program over its input. So the Keychain gets no further entry.

### Messages

Length (4 bytes) and JSON (`ks-code-connected-wire`, `frame.rs`). First message: protocol version, app version, token. Another main version: both say which side to update.

| Limit | |
|---|---|
| A message | 1 MB; a larger event in parts, 8 MB together |
| An event above that | this thread is not synced, and the app says so. Nothing is cut silently |
| Before a side is known | 4 connections, 10 seconds, 64 KB, no thread data |
| Waiting to be sent | 16 MB; the app counts by the program's answers, and more than that ends the connection |
| Still there? | a ping every 15 s; gone after 45 s, by the monotonic clock |
| Connecting again | after 1 to 1.5 s, growing to 60 to 90 s |
| Paired computers | 8 |

An unknown field, kind or number ends the connection. It is never guessed.

## Pairing

1. On the listening computer the person presses "Connect a computer". It shows its address and a PIN of 6 digits, for 2 minutes, for one computer.
2. On the other one they type both.
3. J-PAKE (RFC 8236) over this TLS connection. The two identities in its proofs are role and public key. The confirmation covers the whole exchange and TLS's exported keying material. Someone in between has two TLS sessions, so the confirmation fails.
4. Both show the other's name and the same 20 hex digits, made from both keys and the TLS session, and the person agrees on both. Only now the listener gives a random 256-bit token. When the other side has said that it has it, both keys are pinned and the token counts, not before. The listener keeps only its SHA-256.

**Guesses:** one for each run, on both sides. On the side that shows the PIN: after 3 wrong ones it is gone, after 10 in an hour pairing is closed for an hour. The side that types it gives a guess too, to whoever answers at the address: each time the PIN is typed, and at most 10 times an hour for all addresses together. So an attacker who answers in place of the other computer has 3 guesses in a million for a PIN and one more for each time it is typed to them; in an hour at most 20 with both computers, 1 in 50 000.

**What the other side says** before it has shown that it knows the PIN ("wrong PIN", "still open") is marked `claimed`, and the app says "The computer there says …".

**QR:** a computer has no good way to scan another's screen: it would need the camera, its permission and a reading library. So the first version is PIN only, which D71 allows ("PIN or QR code"). A QR code becomes useful with a phone app.

**Revoking,** on either computer, at once and without the other: a pairing with that computer that still runs ends, token and key are removed, the connection and all its commands end. What the other computer has already, it keeps; nothing can call it back.

## What is synced

The unit is one thread. The person chooses **projects** to share; none at first. A private thread, or a branch of one, is never sent.

| Synced | Never synced |
|---|---|
| messages, titles, models' names, tool calls with results, turns, locked specs, notes, archive | ledger key, keys of models, provider sign-ins, `settings.toml`, `mcp.toml`, variables |
| a project's name | a project's folder as a place to work in: the other computer picks its own |
| | permissions: `ProviderAgreed`, "Allow file changes", Bypass |
| | the project's files. Git is for those |

Paths and keys **inside** a message or a tool's result do go along, as they are part of the conversation. The page says so before the first project is shared.

**Attachments** do not exist in the ledger yet. **Deleting** does not either, only the archive; that is synced. "Remove that computer's threads" deletes its replica.

### Replicas

Each computer writes **only its own** `conversations.db`. What comes from the other goes into a file of its own, `connected/<computer>/conversations.db`: the same format, its own random key, every event sealed again there. Its key is encrypted with the ledger's own. Nothing is ever merged, so there are no conflicts:

- **Place of an event:** thread id and its number *in that thread*, 1, 2, 3 … `seq` stays local. `ThreadBranched.at`, which is a `seq`, is sent as thread and number and turned into the local `seq` again. Parents are sent before their branches.
- **Hash:** each thread has a running SHA-256 over its events in the form they are sent in. It is worked out when the connection starts, not stored, and not when off.
- **Going on:** the receiver says how far it is and its hash. If the sender has the same, it sends the rest. Sending twice changes nothing.
- **Another hash,** because a backup was put back, or a thread became private or is shared no longer: that replica is written anew without it.
- **Form:** written down at `ThreadEvent::payload` in `ks-code-connected-wire`. The first event of a thread names no project, that of a branch says thread and number instead of a `seq`, and a title longer than 400 signs is cut.
- **Size:** at most 256 MB of events for each computer are kept. A thread that does not fit any more is not synced, and is shown.
- **Every event is checked** as at any start (`views::apply`). A bad one stops that thread and is shown. A peer can never put anything into `conversations.db` by syncing.

### Live view

Finished events are written and synced as they come. Text that a model is still writing is sent up to 10 times a second and kept in memory only. The other computer shows "Running on <name>", reads only, and has **Stop** and **Continue here**.

### The dictionary of dictation

**1.3.0, CD-141.** The words that dictation learnt and that the person added (`<data>/voice/words`, about 15 KB) go to every paired computer by themselves, with the threads, whatever projects are shared. They go nowhere else: only through the program's pinned TLS connection, never to a server.

- **Encrypted on each computer with its own key.** The file is sealed with that computer's ledger key (`Seal::close_words`, bound to "ks-code voice words 1" and that ledger). It is never copied as it is: a sealed file means nothing to the other computer. The sending app opens it with its own key and sends the entries as `Message::Words`; the receiving app merges them into its own dictionary and seals the result with **its** key (`take_words`, then `keep_words`, written atomically, `0600`). On the way it is in the clear only inside TLS, as the threads are.
- **A file that does not open is never written over.** When this computer's dictionary cannot be opened (another ledger's, damaged, or the ledger's key not given yet) `take_words` is an error and writes nothing; what came is dropped and comes again at the next connection. Without a ledger there is no sync at all.
- **A merge, not "last writer wins".** Each entry (what the engine wrote, and the word) is there once; `heard` is compared without case, as in learning. Every entry and every removal has a stamp of a Lamport clock (`Words::clock`, which goes up to the largest stamp seen). Per entry the newest change wins, and a removal wins at the same stamp. Two that are both there count as often as the larger one, not both together, as the same correction may be on both. As in learning, the newest correction of a word replaces the older ones. At most 500 entries stay, those used least go; at most 500 removals are remembered.
- **Removals.** Taking a word out, a newer correction, and taking a replacement back write a removal (`Words::gone`, missing in older files, and not written while empty). So a word taken out on one computer goes on the other too, and does not come back; added again later on either, it is there again on both.
- **Nothing that this computer would not have learnt.** Entries from the other computer pass the same checks as learning (`could_be_learnt`: a word, no key, number or address, at most three words, and a correction alike to what was heard). The wire allows at most 1000 entries and removals together, each at most 100 signs, one line, nothing that turns the direction of text.
- **When.** After a connection begins, and whenever the dictionary changed here, including after a merge that changed it. The same dictionary is not sent twice on one connection (`Connected::tell_words`), so two computers stop after at most one round each. No timer.
- **Only where dictation is installed,** and not when the person chose that the dictionary stays as it is: then nothing is taken in, and no folder is made.

What it cannot do: a paired computer that is taken over can send removals for every word with a large stamp and so empty the dictionary on all computers. It cannot read anything that it does not have already.

## One writer

A lease says which computer may write in a thread. It is stored encrypted in `ledger_meta`, changed in the same transaction as the events, and checked inside every `append`, so the window and the `karya` command both obey.

- **It does not expire, and no clock is in it.** A lease that ends by itself lets two write when a computer sleeps or its clock is wrong. Each passing on adds 1 to its number; a smaller number is refused.
- **At first** the computer that started the thread has it.
- **Continue here:** a running answer is stopped first, after a question. The holder sends the rest, writes "given to B, number n, hash h" durably, and only then says so. From then on it refuses to write. B checks the hash, copies the thread into its own `conversations.db` with the same ids and writes that it holds it. On the way back only the new events are added.
- **Not now:** another app on A is in the middle of an answer. A says `busy`, which is neither "an answer runs in this thread" nor a no for good.
- **The answer is lost:** B asks again and gets the same answer, at once after a new connection, otherwise after 20 s in which nothing of the thread came. This time decides only when to ask, never who may write. In between nobody writes, which is safe.
- **The other computer is off or gone:** "Continue a copy here" makes a **new thread** with new ids. Both stay; nothing is merged and nothing lost. There is no "take it anyway".
- **Crash, sleep:** the lease is on the disk and stays as it was. A cut-off turn is marked interrupted by its own computer, as today.
- **Not the same beginning** (a backup was put back, an older app wrote): refused, and offered as a copy.

The model runs on the computer that holds the lease, with the sign-ins there. If the model is not there, the person picks another.

## Commands on the other computer

**Built last, and a switch of its own, off.** Turned on at the computer that will run them, for one named computer and chosen project folders; it ends when Karya Code closes there.

- **Later (when commands on another computer are built, D102 / `08:18`):** Bypass belongs to the chat, so a chat in Bypass asks for no question per command on another computer either. The other computer keeps its own switch (off at first, turned on once there for this computer and chosen folders), its line with the running command, Stop, and the log. `"Continue here"` on another computer carries Bypass along only when that switch is on there; otherwise the chat starts there with `"Ask first"` and says so. There is no `"always allow"` for another computer.
- **The running computer cannot prove that the other one asked.** Who controls the paired computer can run anything as the user. The switch says exactly that. The folder is where a command starts, not a wall.
- The running computer shows a line with the name, the command and Stop, and keeps a log.
- The same runner and limits as [here](cloud-tools.md#commands). The network goes away, or Stop: the command is ended.
- Each has a random number and runs at most once. After a lost connection it is "not known whether it ran", and never repeated by itself.
- Mac `bash`, Windows PowerShell: the model is told which.

**karya-computer on the other computer:** later, after it works on one. It would be one more tool over the same switch, with its own grants there.

## Threats

| Who | What protects, what is left |
|---|---|
| Someone in the same network, listening or in between | TLS 1.3 with both keys pinned; at pairing J-PAKE bound to the TLS session. They see that two computers talk, when and how much, and can interrupt it |
| Someone guessing the PIN | 3 tries, 2 minutes, only while the window is open; on the side that types it, 10 an hour |
| Replay | TLS; tokens only inside it; numbers of events, leases and commands |
| Flooding | the limits above. The program can be brought down, the app not |
| A stolen paired computer | revoke it. It keeps what it has. FileVault or BitLocker and the login protect that |
| A paired computer taken over | reads what is shared, can write false text into its threads, can stop answers. No keys, no other projects, no writing into this ledger. With commands on: everything the user can do |
| Text from it that gives a model orders | is a conversation to the model. Each change and command still asks here |
| Text that deceives the eye | invisible signs written out, as in the questions today |
| The dictionary of dictation | sent only to paired computers inside the pinned TLS link; sealed on each with its own key; a file that does not open is never written over; entries checked as in learning. A computer taken over can empty it on all, not read more |
| A fault in the network program | it has the shared text and its own private key, not the ledger's key |
| A program of the same user | no protection, as [today](encryption.md#what-it-protects) |

## Permissions and firewall

| | Asked | Who can answer |
|---|---|---|
| Mac **listens** | **nothing** from Local Network: Apple exempts listening and accepting TCP (TN3179). The Mac's own firewall, when on, may ask about incoming connections. It is off on the owner's Mac (2026-12-20) | the person |
| Mac **connects**, resolves `.local`, or uses mDNS | Local Network. The system asks for **Karya Code**, as the helper belongs to it, and the yes then covers every program the app starts, models' commands too | only the person |
| Windows **connects** | nothing **?** | |
| Windows **listens** | the firewall's question; an inbound rule needs an administrator | only the person |
| Keychain, Credential Manager | nothing new | |

So the first version has the Mac listen, and needs neither. Apple asks for an Apple-issued signature for reliable tracking of Local Network; ours is self-signed, one more reason.

**Sleep:** the app keeps no computer awake. The connection ends and is made again.

## The ledger's format

`conversations.db` keeps version 2 and events version 1. **No step, no new kind of event, nothing rewritten.** That matters: today's app refuses a whole ledger that has one event it does not know.

| Change | When | An older app |
|---|---|---|
| a row `leases` in `ledger_meta`, encrypted | at the first "Continue here" | does not look at it |
| events of a continued thread, as ordinary events with their own times | at "Continue here" | reads them |
| the folder `connected/` | when a computer is paired | does not look at it |

**Risk for conversations that exist:** syncing does not write to that file. "Continue here" only adds, in one transaction, all or none. What is added cannot be taken out again, only archived. An older app would write into a thread that was given away; the hash finds that, and a copy is offered.

**Going back:** turn it off and delete `connected/`. Before the first "Continue here", the app copies `conversations.db` with SQLite's own backup, once. The copy needs the same key. Tests use ledgers made by 1.0.3, never the person's.

## Dependencies

Approved 2026-12-20 at exactly these versions and only for the program; the app gets no new crate from outside. `windows-sys` 0.52.0 also came into `Cargo.lock`, for Windows on ARM alone: it is in no build of ours. Read from `Cargo.lock`, the packages on this computer and crates.io on 2026-12-20.

| Crate | Version | Licence | In our lock | Audited | Package |
|---|---|---|---|---|---|
| `rustls`, only `std` and `ring` | 0.23.46 | Apache-2.0, ISC or MIT | no | Cure53, 2020, an older version, with ring and webpki; four small findings | 386 KB |
| `ring` | 0.17.14 | Apache-2.0 and ISC | no | in the same audit, older. Only security upkeep, by the rustls team | 1.5 MB |
| `rustls-webpki` (comes with rustls) | 0.103.17 | ISC | no | its forerunner in the same audit | 93 KB |
| `rustls-pki-types` (same) | 1.16.0 | MIT or Apache-2.0 | no | none known | 40 KB |
| `untrusted` (same) | 0.9.0 | ISC | no | none known | 14 KB |
| `curve25519-dalek`, for J-PAKE | 4.1.3 | BSD-3-Clause | yes | Quarkslab, 2019, an older version | 306 KB |

`once_cell`, `subtle`, `zeroize`, `cfg-if`, `getrandom` 0.2.17, `libc` and `cc` are in the lock. Random numbers, HMAC, HKDF and SHA-256 come from `ring`. The six packages above are already on the Mac, as two other apps of the suite use the same versions, so **the Mac downloads nothing**. 0.23.49 is the newest `rustls`; its changes since 0.23.46 have to be read before a release. The program: 1.5 to 2.5 MB (estimate).

| Not taken | Why |
|---|---|
| `aws-lc-rs` 1.20.0 | larger, more build tools on Windows |
| `rcgen` 0.14.12 | raw public keys need no certificate |
| `mdns-sd` 0.23.1 (MIT or Apache-2.0, 205 KB) | a typed name or address does it; mDNS brings the Mac's question |
| `qrcodegen` 1.8.0 (MIT, 15 KB) | no QR in the first version |
| `tokio` | two connections need no async runtime |

### J-PAKE, plainly

There is **no audited J-PAKE in Rust** that we found. crates.io has `tc_jpake` 0.1.0: weeks old, 30 downloads, no audit, its own big-number code. The suite's own J-PAKE is Kotlin over Bouncy Castle and cannot be used here; its design is (the roles, the confirmation, three tries).

| | For | Against |
|---|---|---|
| **A. Our own, on `curve25519-dalek` (Ristretto)** | D71 as decided; no new package; small, about 200 lines; the hard mathematics is in an audited library | hand-written protocol code, not audited; the RFC has no test values for this group |
| **B. `cpace` of 1Password** | Cure53, 2022, nothing significant | another protocol than D71; an early draft (06); not the `cpace` on crates.io, which is by someone else: it would come from GitHub; not looked into |
| **C. `spake2` 0.4.0** | RustCrypto | never audited; no confirmation; another protocol |
| **D. No PIN protocol: a random code of 26 signs** | only HMAC, no new cryptography | long to type, or to carry over by hand |

**A is acceptable to build and try, not to release unseen.** Before a release: a review by somebody who did not write it, every check of the RFC with a test that fails without it (proofs, identities, own proof sent back, the zero point), and agreement with a second small implementation written from the RFC. The tests and the second implementation are there. A first review was made on 2026-12-20; its fixes still need one ([handover](connected-computers-review.md)). D is the way out if that review does not come.

**Building for Windows:** `curve25519-dalek` has to take its `serial` backend (RUSTSEC-2026-0620). `.cargo/config.toml` says so, but a `RUSTFLAGS` in the environment replaces that file's flags. The program then does not compile and says what is missing: `--cfg curve25519_dalek_backend="serial"`.

## Parts

| | Files, all its own | Needs |
|---|---|---|
| 0 | `crates/ks-code-connected-wire` (a crate of its own, so that the app never has the program's crates), `Cargo.toml`s, empty modules | first, alone. Done |
| 1 | `crates/ks-code-connected/src/jpake.rs`, `pairing.rs` | 0. Built |
| 2 | `…/tls.rs`, `frame.rs`, `link.rs`, `node.rs`, `main.rs` | 0. Built |
| 3 | `crates/ks-code-core/src/connected/{share,replica}.rs`, `ledger/*` (nobody else touches it). Built | 0 |
| 4 | `…/connected/lease.rs`, `mod.rs`. Built, with 3 | 0 |
| 5 | `…/connected/commands.rs`, `provider/web_work.rs` | 0, last |
| 6 | `src/connected.rs`, `src/connected_view.rs`, `lang/*`; small hooks in `shell.rs` | 0; hooks after 3 and 4. Built, 1.3.0 (CD-142, CD-143) |
| 7 | the dictionary of dictation: `Message::Words`, `Connected::tell_words`, `Words::merge`, `voice::take_words` | 3. Built, 1.3.0 |

## Tests

- **Without a person:** both programs on 127.0.0.1 with two data folders and a key store in memory. Loopback asks nothing on either system. A made-up peer sends nonsense, wrong keys, old numbers, floods.
- **The lease:** a crash after each step on either side, lost and doubled messages, random order with fixed seeds. Never two writers, never a lost event.
- **Real network:** the Mac listens, the Windows test laptop connects, both started over SSH or a terminal, which macOS exempts from the question. DEV builds, `aiDevTest` folders, made-up threads.
- **Only with the person:** the first start of the finished app on both, since a run from a terminal does not show what the system asks an app.
- **Off:** start time and memory as before, no port open (`lsof`, `netstat`).

## State

2026-12-20, parts 0 to 4. 0, 1 and 2 after the fixes of [two looks](connected-computers-review.md#the-first-independent-review) at them; 3 and 4 not reviewed. 2026-12-21: the app runs the program (`src/connected.rs`, CD-143); its page is shown once the new Settings have it.

| Shown | How |
|---|---|
| Wrong PIN, replay, neutral and malformed elements, reflected messages, three wrong tries, closing the window at any moment | 66 tests of the program's library |
| Foreign or missing key, key without its private half, missing purpose; limits of size, time and number | the same |
| What is shared and what never is, branches, damaged copies, one writer whatever is lost, doubled, in another order or killed, "Continue here" there and back, copies | 41 tests with two computers in one process and made-up threads, also with random order from fixed seeds. The program and the app's side together: two real programs on 127.0.0.1 pair with the PIN (a wrong one first), sync a thread and the dictionary, and one revokes the other (`two_programs_pair_with_the_pin_sync_a_thread_and_words_and_revoke`) |
| The program begins and ends with its input, and refuses nonsense with a reason | 2 tests of the program |
| Mac and Windows 11 in one real network: wrong PIN, pairing, 300 messages each way at once, 7.5 MB in one message, 50 s without a word, new start of either side, revoking | `tests/two_computers.py`, run before and after the fixes |
| Pairing with the Mac's `.local` name typed on Windows; a Mac that falls silent is noticed after 45 s and connected again when it wakes | the name by hand, once, before the fixes; the silence in the script. Silent means that the process was stopped, not that the Mac slept |
| No firewall rule and no administrator on Windows; the program listens at nothing there | the rules counted before and after, 603 each time; the listening looked at once, before the fixes |

Measured twice, the memory once before the fixes: 11.6 MB of memory on Windows and 7 MB on the Mac just after the 7.5 MB message; 7.5 MB in 1.2 to 2.3 s and 33 to 52 ms there and back, both with SSH's own time in them, so the link itself is faster by an unknown amount. Program: 1.9 MB for macOS, 2.4 MB for Windows.

**Not shown:**

- The app's side has not been reviewed by somebody else, nor run over the real network.
- What macOS asks when the app itself starts the program (a run from a terminal is exempt), and what it asks for an outgoing connection.
- Real sleep, a change of the network, a guest network that keeps computers apart, IPv6 between two computers.
- The released kind of Windows build (MSVC, signed): the one tested was built on the Mac with the GNU tools.
- Windows listening, and a Mac with its firewall on. This Mac's is off.
- Real threads. All that was sent was made up.

## 1.3.0: the page, the dictionary and the budgets

**The page.** `src/connected_view.rs` has one way in, `Shell::connected_computers_page(l, c, cx)`, which `src/settings_view/ext_connected.rs` puts below the extension's card under Extensions, Connected Computers, once it is installed. The card has the name, what it does and the switch. It shows `Shell::connected` (`ConnectedPage`): where pairing stands, the paired computers (at most 8) with whether each is connected and who writes in how many threads, and revoking with a second click. What the person asks for goes into `ConnectedPage::asks`, in order, and `src/connected.rs` takes it at once. Revoking takes the computer off the page at once. The page has no timer: the end of a PIN is the program's `TimeOver`. `shell.rs` got three lines: the module, the field and its default.

**Budgets.**

| | How it is kept | Proof |
|---|---|---|
| Start time: nothing | `ConnectedPage::default()` is empty; nothing of this is read, started or listened on at start. The program is started only when the extension is installed and on, and then only for a computer that is paired (after the first frame) or for what the person asked | the page's tests open a window with nothing paired; no thread, socket or file is made. `nothing_starts_while_it_is_off`, `on_with_nothing_paired_it_starts_only_when_asked…` |
| Idle CPU: nothing | no timer in the page, in `Connected` or in the dictionary. `Connected::next_look` gives a time only while "Continue here" waits for an answer; the program's ping every 15 s runs only while a link is up | the code: `grep` finds no timer in `connected_view.rs` and `connected/` |
| No new crate from outside | the page, the dictionary and the tests use crates that are there. The app depends on `ks-code-connected-wire` (our own, no network crate) | `Cargo.lock`: the list in [Dependencies](#dependencies) is unchanged |

## 1.3.0: running the program (CD-143)

`src/connected.rs`. What the app keeps of it is in `<data>/connected/computers`: its private key, the paired computers with their tokens (the listening side only a token's hash) and the projects that each may have, as JSON sealed with the ledger's key (`Ledger::close_computers`, bound to "ks-code connected computers 1" and the ledger), written atomically, `0600`. One that does not open is never written over.

- **Installed and on.** Installed is that `<data>/extensions/karya-connected/karya-connected` and its `about.json` are there, as for the other extensions; on is `[connected] on = true` in `settings.toml`, which is not written while it is off. It is installed as the other extensions ([extensions](extensions.md), CD-160): `Kind::Connected` in `src/extensions.rs`, offered on the Mac and on Windows, with no entry in `mcp.toml`; the card in the overview and on its page has Install, Update, Uninstall and the switch; `karya-connected --check` answers its name after install; `scripts/pack-archives.mjs` packs `karya-connected[-dev]-v<version>-<system>.tar`, on the Mac the program signed with `com.ks.code.connected` (`.dev`); `release.yml` builds it with `-p ks-code-connected`. Installing, updating and uninstalling end a program that runs and wait for it; afterwards it starts again if it is on and a computer is paired. Uninstalling takes away `<data>/connected` and turns it off.
- **When it runs.** Off or not installed: never. On: after the first frame, if a computer is paired; else only when the person asks to pair. It ends when it is turned off, when Settings find its files gone, when nothing needs it any more (nothing paired and no pairing on its way), and when the app quits (its input ends; after 2 s it is ended). On the Mac it listens at port 47531 (DEV 47532) on every address; elsewhere only for a computer that comes to it, or to show a PIN, and it is started anew for that.
- **Its identity.** Before each start, as it gets the private key: on the Mac its signature has to be whole, with the identifier `com.ks.code.connected` (`.dev`) and the certificate that signed the app, as at the install of an extension. Windows has no such check, as for the others.
- **No timer.** What it says is read on a thread of its own, which wakes the window; what goes to it is written on another. New events go out when the window looks at its ledger anyway, and when the program says that a message went out (at most 8 MB wait for each computer).
- **Who listens, which address.** The PIN shows this computer's address in its network and the port; a typed address without a port gets 47531.
- **Sharing.** For each paired computer the page lists the projects, each with a switch; none at first, and it says that paths and keys in shared threads go along.
- **Revoking** changes the kept file at once, with the program or without, and tells the program. The copy of that computer's threads stays on the disk.
- **Words.** After every change of the dictionary here and after a merge that changed it, `Connected::tell_words`; on `Notice::Words`, `voice::take_words`.

## 1.3.0: the other computer's threads in the window (CD-165 to CD-168)

`src/connected_threads.rs`, with small hooks in `shell.rs` (the sidebar, opening a thread, the live row, Stop).

- **Listed.** Under each project the threads of the paired computers whose project there has the same name, with the computer's name beside each; projects with no such name here get a heading of their own. A thread of this ledger that another computer writes in has that computer's name beside it. Private threads are never listed (they are never sent; one that says it is, is left out). The list is read from the copies while the program runs, and again when `Connected` says that something changed, not for live text alone.
- **Read only.** Such a thread opens without a composer and without Branch: "Running on <name>" while it answers, with the text as it arrives as the last row, otherwise "Written on <name>". A thread of this ledger that was given away opens from the other computer's copy, or from this ledger when it is shared no longer.
- **Stop** asks the computer that writes to stop (`Message::Stop`); it stops its own answer (`Notice::StopAsked`). The computer that answers sends its text at most 10 times a second and takes it back when the turn ends.
- **Continue here:** a running answer is stopped first, after a question. Then `Connected::continue_here`, into the thread's own project when it was here before, else the project of the same name, made without a folder when there is none. The window shows waiting (with "Stop waiting", `no_longer_continue`), here (the thread opens to write in), or refused with the reason. While it waits, one task looks again at `Connected::next_look`; with nothing waiting there is none.
- **Continue a copy here** (`Connected::copy_here`), when the computer is not connected, does not offer the thread, or refused it: a new thread with new ids opens; the other one stays.
- **Revoking** takes that computer's threads off the sidebar at once, closes its open thread, and drops what it sends later.

Not done: a computer that breaks the rules is ignored until the program starts again, since the program has no word to end one connection; an address that changes (DHCP) has to be paired again; "Remove that computer's threads" has no button.

## For the owner to decide

| | Question | Recommendation |
|---|---|---|
| 1 | `rustls` 0.23.46, `ring` 0.17.14 and the three that come with them? | yes |
| 2 | `curve25519-dalek` 4.1.3 as a direct dependency, and J-PAKE of our own on it? | yes to build; release only after a separate review |
| 3 | If cargo has to load these same packages on the Windows laptop or in CI? | yes, these versions only |
| 4 | PIN only, no QR, in the first version? | yes |
| 5 | Address or name typed, no finding by itself? | yes |
| 6 | The Mac listens, Windows connects? | yes |
| 7 | Sharing by project, none at first, never private threads? | yes |
| 8 | The lease without expiry; with the other computer gone, a copy? | yes |
| 9 | A program of its own to install, not in the installers? | yes, as D71 |
| 10 | Commands on the other computer: ask only where the person sits, off again when the app closes? | yes, but in a later release |
| 11 | May DEV builds be tried between the Mac and the Windows laptop in `aiDevTest`, the Mac with an open port while the test runs? | yes |
