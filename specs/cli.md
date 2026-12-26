---
type: Specification
title: The karya command
description: The same threads in a terminal, how the window and the command share them, links to a thread, and how the command is installed.
tags: [cli, terminal, hand-off, deep-link]
---

# The `karya` command

Code: `crates/ks-code-cli` (the command in `cli.rs`; `handoff.rs`: links, showing a thread, opening a terminal; `credentials.rs`, `server.rs`; and what the window shares with it: `strings.rs`, `settings.rs`, `keys.rs`, `logs.rs`), `src/cli.rs` (macOS: the same command through the app's own program), `src/shell.rs` (`may_write`, `look_around`, `continue_here`).

`karya` is the same code as the app (the part of it that has no window, in `ks-code-cli`): the same encrypted ledger, engines, ways of working and questions before a change. Nothing of it stays running. A DEV build calls it `karya-dev`.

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

- While the command answers, the window shows what it writes, looks once a second (every fifth second while it is behind another window and no answer arrives, and at once when it comes forward), and has **Stop it and continue here**. A question typed there stays in the composer.
- While the window answers, the command says so and writes nothing.
- **Open in terminal** on a thread opens the system's terminal with `karya --resume <id>` in the project's folder. On macOS this is a file `open.command` in the app's folder, so the app needs no permission to control Terminal. On Windows the system opens the terminal chosen there. Agni Forge can be offered first once it can be asked to run a command.
- `/open` shows the thread in the window.

## Links

`karya://thread/<id>` (DEV: `karya-dev://`) opens the app with that thread. Only 32 hexadecimal digits are taken as an id, and a link can do nothing but show a thread that is there.

There is one window at a time (`window.lock`). A second start, which is how Windows opens a link, writes the wish into `show.txt` and ends; the open window reads it within a second and comes to the front.

## How it gets on the PATH

- **Windows:** the installer puts `karya.exe` beside the app, its folder on the person's `PATH` and the link scheme under `HKCU\Software\Classes`. Uninstalling takes all of it away. The command is a program of its own, because a Windows app has no terminal, and it is the small one: `crates/ks-code-cli` has no gpui in it. It reads the ledger's key from the Credential Manager with `CredReadW` and `CredFree`, declared by hand, under the same target name, user and bytes that gpui writes (`zed:url=<name>`, the app's name, 32 bytes), and wipes the buffer that the system lent. For a ledger that has a key it never makes another; for a new ledger it makes the first key as the window does (`CredWriteW`) and reads it back. One test writes with gpui and reads with the command, and the other way round.
- **macOS:** the app's own program is the command when it is started by that name, so it has the same signature and the Keychain knows it; it makes the entry its own as the window does, and says one line before the system asks (a program of its own would make the Keychain ask again after every update, because without a paid team it ties an entry to the exact build). Settings has a line to copy that makes the link in `/usr/local/bin`; the app itself never asks for the administrator's password.

## Starting a shared server on Windows

`karya --start-server <names> <program> [arguments]` is not in the help. A provider's program starts a [shared server](servers.md) in the project's folder and with all its variables, and `python -m x` there would load a module that the project brings. `mcp.rs` therefore gives the program the small `karya.exe` beside the app instead of the server itself (as it gives `/bin/sh` on macOS). It goes to the home folder, starts the program with only the variables named in `<names>` (separated by spaces, compared without regard to case) and `PATH`, hands input, output and errors on unchanged, and ends with the program's exit code. The program is tied to a Job Object with "kill on close" (declared by hand), so it ends when `karya.exe` does, however that happens. The arguments are passed exactly as given and never read by a shell. Without the file beside the app the server is left out.
