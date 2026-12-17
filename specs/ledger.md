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

The file is opened with an exclusive lock: a second app gets "in use" and does not touch it. On macOS only the user can read it (mode 0600).

## Versions

| What | Number | When it changes |
|---|---|---|
| The file | `PRAGMA user_version`, `schema::STEPS`; 1 was the plain file, 2 is the first encrypted one | A new step at the end of the list. All missing steps run in one transaction; a released step never changes and no step rewrites an event |
| Payload of an event | `EVENT_VERSION`, stored per row | A change old code cannot read. `Event::decode` keeps reading every older version |

A file of a newer app, of another program, or that is no database is refused before anything is written to it. An event that cannot be read is an error with its number, never skipped.

## Search

FTS5 over titles and messages: all words must be in one message or title, each as a beginning, newest first, one line per thread. Marks are part of a word (`categories … Mn Mc`), otherwise Hindi words would be cut at each matra. Index and question are folded the same way: nukta and joiners dropped, ँ as ं.

## Tests

`cargo test -p ks-code-core`: events with every control character and line end; random use (12 fixed seeds) where the views must equal a full replay; a frozen plain ledger of version 1 (`tests/ledger-v1.sql`, never edited) that has to be moved with everything in it; a failing step that must undo the good one before it; a writer process killed six times in the middle of its writes, with everything it reported as saved still there; a clock that stands still or runs backwards.
