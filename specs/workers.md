---
type: Specification
title: Helpers
description: How a model gives tasks to other models, what those may do, the copies they change files in, and what the person decides.
tags: [workers, helpers, tools, mcp, worktree, permissions]
---

# Helpers

Code in `crates/ks-code-core/src`: `workers.rs` (the helpers of a turn), `git.rs` (copies and changes), `tools.rs` (how a provider's program calls the app's tools). The window shows them in `helpers_line` and asks in `decision` (`src/shell.rs`).

## The tools

| Tool | Does |
|---|---|
| `spawn_worker` | starts a helper on one task and returns its id at once. `tier`: fast, standard (the usual one), deep, review; `may_change` |
| `wait_workers` | waits for some or all and returns their reports |
| `apply_worker` | asks the person to take a helper's changes into the project |

The program calls them with MCP messages inside the stream it already speaks with the app (a server of the type `sdk` in `--mcp-config`). So there is no port, no token, no further program, and nothing another program on the computer could call. Claude Code 2.1.332 was tried with it on 2026-12-19. An engine whose program cannot do this is offered no tools (`Adapter::takes_tools`).

## What a helper may do

- **Never more than the turn that starts it.** In Plan, Spec and Review a helper only reads.
- It reads the project, or changes files in **its own copy**: a git worktree of the last commit, in the app's folder, on a branch `karya/…`. What the person has not committed is not in it. It is asked nothing: a change of a file inside the copy is allowed, everything else is refused, also through a link, with `..`, or in `.git`.
- It runs no commands, has no tools of the app and so starts no helpers.
- At most 5 run at a time; Settings offers 3, 5, 8 and 12 (`max_helpers` in `settings.toml`; any other number counts as 5). In one turn there are twice as many, at least 12. The model is told both numbers in the system text, and `Workers::start` keeps them.
- It gets the task and nothing of the conversation. Its last message is the report.

## The model

The first model of the tier in the parent's own provider, then in another one, then the parent's model. `review` takes a model of another provider when there is one. The tiers are in the provider descriptions (`tier`).

## What the person decides

- **Taking changes over** is always asked, with the whole difference on the screen. One that is too long to show is not taken over. Accepted changes are put into the project's files whole or not at all, and are not committed. If they do not fit, or the person says no, they stay on the branch and the model is told its name.
- **A `deep` model** is asked about before it starts; Settings can turn that off.
- **No helpers at all:** a switch in Settings.

## The end

Helpers end with the turn: Stop, a failure, closing the window and the end of the answer stop their programs and what those started. Copies are removed when a helper is done. What a crash left is removed before the next copy is made; a lock file tells what is still in use. Git is the person's own program, started without the repository's hooks.

## Limits

- A provider's own program on Windows ends with everything it started through `taskkill /T` when the app stops it. When the app itself is killed, the programs end when they find their input closed, which is later. A Job Object would end them at once; it needs a dependency or `unsafe`, and the owner decides about that.
- Helpers of one turn do not see each other's changes.
