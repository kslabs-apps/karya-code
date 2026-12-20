---
type: Specification
title: Looking things up, notes and private threads
description: The app's reading tools for models, the notes of a project, private threads, and what the person is told before anything leaves the computer.
tags: [tools, mcp, notes, privacy, tokens]
---

# Looking things up, notes and private threads

Code in `crates/ks-code-core/src`: `lookup.rs` (the tools), `ledger/mod.rs` ("What other chats may know"), `turn.rs` (`untold`). The tools are called the way [helpers](workers.md) are: inside the stream to the provider's program, with no port and no further program. The person's own MCP servers are a thing apart: [servers](servers.md).

| Tool | Returns |
|---|---|
| `search_chats`, `read_chat` | other threads of the same project, in parts, the newest messages first |
| `read_notes`, `add_note` | the project's notes; a note has at most 1,000 bytes |
| `read_index` | the project's `specs/index.md`, `docs/index.md` or README, or the headings of one Markdown file with their lengths |
| `read_section` | one section of a Markdown file |
| `read_lines` | the text of any file, such as code, in parts |
| `search_code` | text in the project's files (case does not matter, `word` for whole words, `folder` to narrow), as `path:line: text` in the order of the paths; the same refusals as `read_lines`, no links, no large or binary files; at most 5,000 files, 16 MB read, 100 matches, 200 bytes a line and 3 seconds, and the answer says when it was cut |
| `repo_map` | the files and folders of one folder, with counts, without what git ignores |

**None of them reads** what git ignores, or a file whose name says that it holds a password or key (`.env`, `*.pem` and the like).

One answer has at most 20,000 bytes, so that a model reads the part it needs and not the whole file. Paths outside the project are refused, also through a link. Helpers do not get these tools.

## What a model may know of other threads

Every read goes through `Ledger::may_know`, which looks at how things are at that moment:

- only threads of the **same project**;
- none that is **private**, or that was branched from a private one;
- no note that was made in such a thread. The thread itself still reads its own notes.

A branch of a private thread starts private. Making a thread private stops later reads; what a model read before that cannot be called back.

Notes may hold what a model found in some file, so they are given to a model as information and not as instructions. The person sees them in Settings and can remove them. The event stays in the encrypted ledger.

## Before anything leaves the computer

A provider's description says `on_this_computer = true` when nothing leaves it; without a word, it counts as elsewhere. Before the first question of a project goes to such a provider, the app says what is sent, and waits. Nothing is written or sent before the yes, which the ledger keeps for that project and provider, so the window and the command share it. With nobody there, the command does not send. A helper is never of a provider that the person was not told about.
