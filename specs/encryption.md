---
type: Specification
title: Encryption of saved conversations
description: What of the ledger is encrypted and what stays readable, how records are bound to their place, where the key lives, what a lost key means, how a plain ledger is moved, and the threat model.
tags: [encryption, ledger, keychain, security, privacy]
---

# Encryption of saved conversations

Decision of the owner, 2026-12-17 (CD-001): saved conversations are encrypted before the first release, in pure Rust, with the key in the system's own store. Code: `crates/ks-code-core/src/ledger/seal.rs`, `plain.rs`, and `src/keys.rs`; on the Mac also `own_key.rs`, `keychain.rs` and `hand_over.rs` in `crates/ks-code-cli/src/`.

## What it protects

| Against | Protected |
|---|---|
| Someone with a copy of the file: a backup, a lost or sold disk, a cloud folder, another account of the computer | **Yes**, as long as they do not also have the key from the Keychain or the Credential Manager and what opens it (the login password) |
| Someone who changes the file | Noticed, see [Binding](#binding); the app then refuses the ledger |
| A program running as the same user, or a person at the unlocked computer | **No.** It can open the app, read its memory, or ask the system for the key. The Keychain asks first when another program wants it; the Credential Manager does not |
| Memory written to disk by the system (sleep image, swap), and screenshots | **No**; that is for FileVault and BitLocker, which stay recommended |

## What is encrypted

One record per event, with its whole content: message text, titles, project names and paths, tool names, arguments and results, model names, attachments when there are any, the kind of the event, and the ids of projects, threads, messages and turns.

**Nothing else that could be read is written.** The views and the search index live in memory only and are worked out from the events at every start. So there is no plain index, and SQLite's WAL holds only encrypted records. SQLite's temporary data is kept in memory too.

**Still readable in the file:** how many events there are, their order, the time each was written, the size of each, the format version, a random id of the ledger and the id of its key. From sizes and times one can guess when someone worked, and how long messages are. Since 1.9.0 the size is that of the compressed text, so it also says a little about how much a text repeats itself. That would help only somebody who can put text of their choice beside a secret in one event, again and again, and see each size. `model-keys.json` shows how many models have a key, their random ids and the length of each key. `settings.toml` is not encrypted: the person's own models with their addresses, language, theme, window place, the last model, and the id of the last thread.

## Records

XChaCha20-Poly1305 (crate `chacha20poly1305`). A record is nonce (24 bytes), ciphertext, tag (16 bytes).

**Nonce:** random, from the system's generator, new for each record. Not the event's number: after an old copy of the file is put back, the same number would be used again with other text under the same key, which breaks the cipher. 192 random bits do not repeat in practice.

### Binding

The associated data of a record are a format mark, the ledger's id, the event's number, its time, its format version, and **the tag of the record before it**. The thread's id is inside the ciphertext and so can neither be read nor changed. One more record, the head, holds the number and tag of the last event and is replaced in the same transaction. Every start checks the whole chain.

| Change to the file | Result |
|---|---|
| A byte, a time or a number changed; records swapped; one removed, added or taken from another ledger | refused, with the event's number |
| Events cut off at the end | refused: the head does not fit |
| The **whole** file replaced by an older copy of itself | **not noticed.** It looks like a restored backup; only a counter outside the file could tell, and that would refuse real backups |

## The key

256 random bits, made at the first start, one per ledger. It is stored before anything is encrypted with it, and read back once. On Windows gpui's safe credential functions do the storing. On the Mac the app calls the Security framework itself, with the crates that gpui uses (`objc2-security`, `objc2-core-foundation`): see [without a question](#without-a-question). The small `karya` command on Windows reads the key itself (`CredReadW`, `CredFree`, `CredWriteW`, declared by hand in `crates/ks-code-cli/src/credentials.rs`, with the same name, user and bytes, and wiping what the system lent), so that it carries no window code; [the command](cli.md#how-it-gets-on-the-path):

| System | Where | Protected by |
|---|---|---|
| macOS | Keychain, login keychain, not synced | the login password; another program is asked about |
| Windows | Credential Manager, for this computer | DPAPI with the user's login; gpui has no direct DPAPI call |

- **Name:** `com.ks.code/ledger-key/<key id>`, for DEV builds `com.ks.code.dev/…`. The id is random and stands in the ledger. A new key always gets a new name, so no key is ever overwritten. Only on the Mac an entry is removed and written again, with the same key, in the order below.
- **Version and rotation:** the key's id is its version. A ledger has one key. Changing it means writing the ledger anew under a new key, by the same steps as the move below. There is no button for it yet. A stolen key also opens every old copy of the file, whatever is rotated later.
- **In memory:** wiped when the ledger is closed. The conversations themselves are in memory as plain text while the app runs.

### Without a question

macOS keeps a list of the exact builds that may read an entry without asking. Our certificate has no Apple team, so each version is a stranger to the entry of the one before; "Allow" lets it read once, and only "Always Allow" puts it on the list. **The build that makes an entry is on its list from the start.** So every version makes the entry its own (Spec 44, 2026-12-26). Windows does not ask and is not changed.

Each entry has a note with the `cdhash` of the build that made it, never anything of the key. A note can be read without a question. The second entry is called `<name>/next-<first 12 digits of the cdhash>`.

| When | What |
|---|---|
| At a start | Read without any question: the entry whose note names this build, else the usual one, else a second one of another build. A key that does not open the ledger is passed over. Only if none can be read, the window says why, and then the system may ask |
| After the key **has opened the ledger** | 1. Write the second entry, read it back, compare. 2. Remove the usual one, write it again as this build's own, read it back, compare. 3. Remove the second one, and those that stopped updates left |
| An update inside the app | The old version starts the program of the new app as its child, `--take-over-key`, and gives it the id and the key through standard input. The child writes its second entry, reads it back, says `ok` and ends: no window, no ledger, no lock |

- **The order never changes:** the usual entry goes only after the second one was read back and holds the key that has opened the ledger. Stopped at any point, one readable entry is left and the next start goes on (`own_key_tests.rs`).
- **Steps 2 and 3 wait** until an update is confirmed and the previous app is gone. They are looked at again at every start, beside the opening of the window, which does not wait for them. So the way back finds the old version's own entry. An update can also begin while this work goes on: it leaves its mark before its version makes an entry, and the app looks for that mark directly before every removal.
- **Before the key is handed over:** the updater has checked the release's signature, the checksum, the id and the version. Then the app refuses a link in the new app and another program than `ks-code`, asks `codesign --verify --strict`, and compares the designated requirement with that of the running app. The file could still be changed after that. So the child is started standing still, and the system is asked whether the running child itself, not its file, fits this app's designated requirement. Only then the key is read, the child goes on and gets it; any other child is ended before its first step. (Checked only after it runs, a wrong program could leave a helper at the pipe and then become the right one.) A child that does not say `ok` within 5 seconds is ended. Whatever fails, the update goes on and the new version asks once.
- **Only the app that has the ledger's lock** changes entries. A second one with a wrong key is removed, and the usual one stays as it is.
- **Removing goes by the place of the app that made the entry**, and the second one was made where the update waited. Then `/usr/bin/security delete-internet-password -s <name>` does it: started directly, with a checked name of this app variant, and no secret.
- **The key** is in no argument, environment variable, file, log or journal; our copies of it are wiped. An error is one line in the journal, `key-not-own` or `key-not-handed-over`.
- **One question is left** at an installation by hand from the disk image, and at the update from 1.6.1 or older. "Allow" is enough. After "Deny" the window has **Try again**; nothing is deleted or made new.

Going back to 1.6.1 or older: it knows only the usual name, finds it and asks once. Only if the app was stopped just between removing and writing the usual entry, it says that the key is missing; it makes no new one, and the newer version opens the conversations again.

### Keys of models

The ledger's key is the **only** entry of the app in the system's store. macOS asks about every entry by itself, and again when the program has another signature, so one entry for each added model meant one question for each (CD-008).

The keys of [a person's own models](providers.md#models-of-ones-own) are in `model-keys.json` beside the ledger, readable for the user's account only (mode 600; on Windows the rights of the profile), each encrypted with the ledger's key in the same way as a record. The associated data are a mark of their own, the ledger's id, the model's id and its address.

| Change | Result |
|---|---|
| Another address or id in `settings.toml`; a key swapped with that of another model, cut, changed, or from another ledger | does not open; the model says that its key is not there, and nothing is sent |
| The whole file replaced by an older copy | not noticed: an old key comes back, still only for its own model and address |
| The file cannot be read | nothing is written over it; a new model with a key is not added |

**What it costs in safety:** who has the ledger's key and the files now has these keys too. Before, they needed a second entry of the same store, which the same login password opens. In memory a key is wiped when it is let go of; what is written is only the encrypted text.

DEV builds of 2026-12-19 had an entry for each model. A DEV build takes them over at its start, asks the system once for each address, and then removes them. No released version had any.

### The dictionary of dictation

`voice/words` beside the ledger, sealed in the same way with a mark of its own ([karya-voice](karya-voice.md#words)).

### Lost or refused

| What happened | The app |
|---|---|
| The ledger names a key the system does not have | says so in English or Hindi, changes nothing |
| The system or the person refuses the key | says so; on the Mac **Try again** asks again, on Windows opening the app again |
| The key does not open the ledger | says so |

The keys of models are lost with it, and are typed in again. It never makes a new key for a ledger that has one, and never deletes, renames or overwrites that ledger. **There is no second way in:** without the key the conversations are gone. A backup of the app's folder alone is not enough; the Keychain or the Windows user profile belongs to it, and a Windows credential cannot be moved to another computer.

## What it costs

The views are worked out from the events at every start, so opening now takes time that grows with the ledger. Measured on an Apple silicon Mac, optimised build, 10,002 messages in 100 threads (about 200 words per answer), 2026-12-17:

| | Plain, before | Encrypted |
|---|---|---|
| Opening | 0.6 ms | 214 ms |
| Search, a rare word | 0.10 to 0.15 ms | 0.09 to 0.12 ms |
| Search, a common word, 50 results | 5.0 to 5.7 ms | 4.0 to 4.1 ms |
| Writing one turn | 0.30 ms | 0.16 ms |
| File | 45.6 MB | 20.1 MB; the rest is in memory while the app runs |

Opening runs beside the window's thread. Ten times as many messages would take about two seconds; then an encrypted snapshot of the views would be the next step. Not measured on Windows. Repeat it with `cargo test --release -p ks-code-core -- --ignored --nocapture size_of`.

## Tests, and what they leave open

Wrong key, changed, cut, swapped, moved, removed and foreign records, a cut file; a search of every file for known text in UTF-8 and UTF-16 while the app runs (with the WAL) and after it; every stage of the move, and a move killed at twelve different moments, some of them after it had finished. The [self-test](self-test.md) repeats the search on the real app after a kill, and starts it without the key.

Tests and the self-test use a key store in memory and **never touch the Keychain or the Credential Manager**. So these are not proven by them: that the real store keeps the key over a restart, what the system asks and what a refusal looks like, and all of this on Windows. What macOS asks after an update was tried by hand with DEV builds of three versions (2026-12-26). They need one start by hand of a DEV build on each system.

## Moving a plain ledger

The plain file is `ledger.db` (format 1), the encrypted one `conversations.db` (format 2 and later). Two names, so that a left-over WAL of one can never be applied to the other.

1. Take the lock of `ledger.db`; make a key and store it.
2. Write every event, encrypted, into `conversations.new` in one transaction, and close it.
3. Open it again and compare every event with the plain one.
4. Rename it to `conversations.db`, which happens at once or not at all.
5. Open `conversations.db` as at every start.
6. Only then remove `ledger.db` and its WAL.

A crash before 4 leaves the plain ledger as it was, and the next start begins again. A crash after 4 leaves both: the next start compares them and removes the plain one only if every event of it is in the encrypted one. If not, for example because an older version of the app was used in between, both stay and the window says so.

**What cannot be erased:** removing a file does not wipe it. On an SSD the old blocks stay until the drive reuses them, and file system snapshots, Time Machine and other backups keep their copies. Overwriting would not help there, so the app does not pretend to. Only a disk encrypted from the start covers this. No released version ever wrote a plain ledger; only DEV builds did.
