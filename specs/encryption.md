---
type: Specification
title: Encryption of saved conversations
description: What of the ledger is encrypted and what stays readable, how records are bound to their place, where the key lives, what a lost key means, how a plain ledger is moved, and the threat model.
tags: [encryption, ledger, keychain, security, privacy]
---

# Encryption of saved conversations

Decision of the owner, 2026-12-17 (CD-001): saved conversations are encrypted before the first release, in pure Rust, with the key in the system's own store. Code: `crates/ks-code-core/src/ledger/seal.rs`, `plain.rs`, and `src/keys.rs`.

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

**Still readable in the file:** how many events there are, their order, the time each was written, the size of each, the format version, a random id of the ledger and the id of its key. From sizes and times one can guess when someone worked, and how long messages are. `model-keys.json` shows how many models have a key, their random ids and the length of each key. `settings.toml` is not encrypted: the person's own models with their addresses, language, theme, window place, the last model, and the id of the last thread.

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

256 random bits, made at the first start, one per ledger. It is stored before anything is encrypted with it, and read back once. gpui's safe credential functions do the storing, so this needs no further crate and no `unsafe` of our own. Only the small `karya` command on Windows reads the key itself (`CredReadW`, `CredFree`, `CredWriteW`, declared by hand in `crates/ks-code-cli/src/credentials.rs`, with the same name, user and bytes, and wiping what the system lent), so that it carries no window code; [the command](cli.md#how-it-gets-on-the-path):

| System | Where | Protected by |
|---|---|---|
| macOS | Keychain, login keychain, not synced | the login password; another program is asked about |
| Windows | Credential Manager, for this computer | DPAPI with the user's login; gpui has no direct DPAPI call |

- **Name:** `com.ks.code/ledger-key/<key id>`, for DEV builds `com.ks.code.dev/…`. The id is random and stands in the ledger. A new key always gets a new name, so no key is ever overwritten. The app never deletes one.
- **Version and rotation:** the key's id is its version. A ledger has one key. Changing it means writing the ledger anew under a new key, by the same steps as the move below. There is no button for it yet. A stolen key also opens every old copy of the file, whatever is rotated later.
- **In memory:** wiped when the ledger is closed. The conversations themselves are in memory as plain text while the app runs.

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
| The system or the person refuses the key | says so; opening the app again asks again |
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

Tests and the self-test use a key store in memory and **never touch the Keychain or the Credential Manager**. So these are not proven by them: that the real store keeps the key over a restart, what the system asks and what a refusal looks like, whether macOS asks again after an update (the app is not signed by a paid certificate), and all of this on Windows. They need one start by hand of a DEV build on each system.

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
