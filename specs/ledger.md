---
type: Specification
title: Thread ledger
description: The event-sourced SQLite file that holds projects, threads, messages, tool calls, model switches and branches, its guarantees, its versions and how they are tested.
tags: [ledger, sqlite, events, migration, search]
---

# Thread ledger

Code: `crates/ks-code-core/src/ledger/`. One encrypted file, `conversations.db`, next to the settings (see [shell](shell.md)); [encryption](encryption.md) says how, where its key is and how the older plain `ledger.db` is moved. Nothing in it knows about the window or about any provider.

## Events and views

- `events` holds facts in TOML, one encrypted row each, and is append-only: two triggers refuse every `UPDATE` and `DELETE`. The kinds are the variants of `Event` (`event.rs`).
- The views (`projects`, `threads`, `messages`, `tool_calls`, `model_switches`, `turns`, the FTS5 table `search`) are in memory only and are worked out from the events by one function, `views::apply`. It runs when an event is added and for all events at every start, so they cannot disagree. It refuses an event that makes no sense, and the whole command is undone.
- **Order and ids need no clock.** The order of everything is `seq`, the next number after the last event, never used twice. An id is 128 random bits. `at_ms` is written for showing only.
- **A branch copies nothing.** It names its parent and the last shared event. A tool result that came after that event is not part of the branch.
- **Turns.** `begin_turn` writes the question and the start of the turn together. A thread has one open turn at most.

## What is safe when

WAL with `synchronous = FULL`: when a command returns, its events are on the disk. After a crash the ledger has every command that returned, and at most the one that was running; a turn that was cut off is marked `interrupted` on the next start. Text a model was still writing is kept in memory until the turn ends or calls a tool, so a crash loses that text, not the question.

On macOS only the user can read the files (mode 0600).

## Several apps

Several apps may have the ledger open, and one of them writes: its **owner**. The window and the `karya` command share it this way ([command](cli.md)).

- **Who it is.** The first app to open the ledger. It holds a lock on the empty file `conversations.lock`; the system lets go of it when the app ends, also after a crash. Only the owner makes a new ledger, takes a migration step or moves a plain ledger: until that is done, others get "in use".
- **Everybody else reads along.** `refresh` reads only the events after the last one it knows (`WHERE seq > ?`), with the same check of the chain as at the start. When nothing was written it costs one `PRAGMA data_version`.
- **Taking over.** `take_over_if_idle` when no turn is open or the owner has ended: what an app does before it writes. `take_over_if_free` only when the owner has ended; `take_over` also in the middle of an answer. In one `BEGIN IMMEDIATE` transaction the new owner reads what it has not seen, so that it goes on from the real last event, and writes the next number into `ledger_meta` (`owner`). Numbers only grow.
- **The one before can write nothing more.** Every write compares its own number with the one in the file inside its own `BEGIN IMMEDIATE` transaction, so nothing can come between the look and the write. An app that slept through the take-over gets `NotOwner`, its transaction is undone, and it reads along from then on. The number decides, not the lock: the lock only says whether the owner still runs. An owner that took over from a running app cannot have that app's lock, so each number also has its own (`owner-0.lock` to `owner-3.lock`, in turn), taken before the number can be seen.
- **Open turns.** Whoever becomes the owner marks turns that are still open as `interrupted`.
- Another app may keep the file busy for up to 5 seconds (`busy_timeout`) before a command fails with "in use".

The number is not encrypted or signed. Someone who can write the file can change it, and can then only make an app stop writing; the events and their chain stay protected ([encryption](encryption.md)).

## Versions

| What | Number | When it changes |
|---|---|---|
| The file | `PRAGMA user_version`, `schema::STEPS`; 1 was the plain file, 2 is the first encrypted one | A new step at the end of the list. All missing steps run in one transaction; a released step never changes and no step rewrites an event |
| Payload of an event | `EVENT_VERSION`, stored per row | A change old code cannot read. `Event::decode` keeps reading every older version |

A file of a newer app, of another program, or that is no database is refused before anything is written to it. An event that cannot be read is an error with its number, never skipped.

## Search

FTS5 over titles and messages: all words must be in one message or title, each as a beginning, newest first, one line per thread. Marks are part of a word (`categories … Mn Mc`), otherwise Hindi words would be cut at each matra. Index and question are folded the same way: nukta and joiners dropped, ँ as ं.

## Tests

`cargo test -p ks-code-core`: events with every control character and line end; random use (12 fixed seeds) where the views must equal a full replay; a frozen plain ledger of version 1 (`tests/ledger-v1.sql`, never edited) that has to be moved with everything in it; a failing step that must undo the good one before it; a writer process killed six times in the middle of its writes, with everything it reported as saved still there; a clock that stands still or runs backwards; two apps that take the ledger from each other all the time from two threads, where every event that was reported as written is there once and no other.
