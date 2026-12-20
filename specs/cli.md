---
type: Specification
title: The karya command
description: The same threads in a terminal, how the window and the command share them, links to a thread, and how the command is installed.
tags: [cli, terminal, hand-off, deep-link]
---

# The `karya` command

Code: `src/cli.rs` (the command), `src/handoff.rs` (links, showing a thread, opening a terminal), `src/shell.rs` (`may_write`, `look_around`, `continue_here`).

`karya` is the same library as the app: the same encrypted ledger, engines, ways of working and questions before a change. Nothing of it stays running. A DEV build calls it `karya-dev`.

| | |
|---|---|
| `karya` | a conversation in this folder |
| `karya "question"`, or the question through a pipe | one answer, then it ends: 0 when the answer is whole, 1 when not, 2 for wrong options |
| `--continue`, `--resume <id or link>` | goes on with the last thread of the folder, or a given one |
| `--plan`, `--model provider/model`, `--list`, `--help`, `--version` | |
| `/quick /plan /spec /build /lock /update-spec /approve /review /model /new /private /notes /threads /open /exit` | inside a conversation |

- **The folder is the project.** Its real path is looked up; a folder that is new gets a project with the first question.
- **Deciding.** Each change and command is shown whole and needs `y` (or `a` for all file changes of this answer). Anything else asks again, the end of the input is a no, and with no terminal to ask in nothing is allowed. There is no option that allows everything.
- **A spec.** `/spec` turns a plan that waits into a spec, else the next question is for one. `/lock` locks it and says where its file is; `/approve` locks and builds it, or builds an approved plan. `/update-spec`, or `/lock --update`, shows what changes in the file of the spec that was locked before and writes it after a `y` ([ways of working](modes.md#from-a-plan-to-a-build)).
- **Text of a model** cannot steer the terminal: signs that are not seen are written out.
- **Ctrl+C** ends the command and the engine's program with it. The turn is marked as interrupted at the next start.

## Window and command on one ledger

Whoever writes becomes the owner, without a word, when no answer is running (`take_over_if_idle`, [ledger](ledger.md#several-apps)). So one can go back and forth between the two.

- While the command answers, the window shows what it writes, looks once a second while it is in front (every fifth second when it is behind another window and no answer arrives, and at once when it comes forward), reads nothing while the ledger, its `-wal` and `show.txt` are as they were, and has **Stop it and continue here**. A question typed there stays in the composer.
- While the window answers, the command says so and writes nothing.
- **Open in terminal** on a thread opens the system's terminal with `karya --resume <id>` in the project's folder. On macOS this is a file `open.command` in the app's folder, so the app needs no permission to control Terminal. On Windows the system opens the terminal chosen there. Agni Forge can be offered first once it can be asked to run a command.
- `/open` shows the thread in the window.

## Links

`karya://thread/<id>` (DEV: `karya-dev://`) opens the app with that thread. Only 32 hexadecimal digits are taken as an id, and a link can do nothing but show a thread that is there.

There is one window at a time (`window.lock`). A second start, which is how Windows opens a link, writes the wish into `show.txt` and ends; the open window reads it within a second (within five when it is behind another window) and comes to the front.

## How it gets on the PATH

- **Windows:** the installer puts `karya.exe` beside the app, its folder on the person's `PATH` and the link scheme under `HKCU\Software\Classes`. Uninstalling takes all of it away. The command is a program of its own, because a Windows app has no terminal.
- **macOS:** the app's own program is the command when it is started by that name, so it has the same signature and the Keychain knows it. Settings has a line to copy that makes the link in `/usr/local/bin`; the app itself never asks for the administrator's password.
