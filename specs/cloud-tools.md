---
type: Specification
title: Changes and commands of models by API
description: How a model that has no program of its own changes files and runs commands, what is refused, and how a command ends.
tags: [providers, tools, permissions, security, commands]
---

# Changes and commands of models by API

Code: `provider/web_work.rs` (what is done), `provider/web.rs` (`Talk::begin`, where a tool is offered and called). Claude, Codex and Gemini bring a program that does this; for a [model of one's own](providers.md#models-of-ones-own), on this computer or elsewhere, the app does it.

| Tool | Does |
|---|---|
| `Edit` | replaces an exact text that is in the file once, or everywhere with `replace_all` |
| `Write` | writes a whole file: a new one with its folders, or over one that the model has read |
| `Bash`, on Windows `PowerShell` | runs a command in the project's folder |

They are offered only in Quick and Build and only in a thread with a folder. In Plan, Spec and Review they are not there, and a model that calls one anyway is told that there is no such tool.

## Every one asks

The question is the one that the other providers' programs lead to (`Delta::Asks`), so [the panel, the three replies and the list beside the way of working](modes.md#deciding) are the same: "Allow all file changes" holds for files in this answer, commands ask each time, and "Bypass" allows both. Calls are made one after the other, in the model's order.

- **Shown is what will be done:** the path and the changed lines, or the whole command. Signs that cannot be seen are written out; a path that has one is refused. A change longer than 400,000 bytes is refused, not cut.
- **Done is what was shown.** The app keeps the whole text of the file from before the question. When the file is another one after the yes, or a new file is there meanwhile, nothing is written.

## Files

- **Read first.** A file that is there is changed only when the model has read it with `read_lines` in this answer and it is the same still. An own change counts as read. `read_lines` refuses what git ignores and what may hold a key, so those cannot be changed either.
- **Refused:** everything outside the project, `.git` at any depth and also behind a link, a file that is a link, files that by their name hold a password or key, files above 4 MB or that are no UTF-8 text, write-protected files, and on Windows other spellings of a name (`GIT~1`, `a.txt.`, `a.txt:x`). All of it is looked at again just before writing.
- **Written** beside the file and then renamed, with the file's rights. Windows line ends stay what they are.

## Commands

- `/bin/bash` without the person's own start files, and Windows PowerShell without a profile. `PATH` is the app's, with Homebrew, `/usr/local/bin`, `~/.local/bin` and `~/.cargo/bin` added on macOS. There is no input.
- **Time:** 120 seconds, or what the model asks for, at most 600.
- **Output:** both streams together. The model gets the first and the last 10,000 bytes. Above 64 MB the command is ended.
- **The end:** Stop, the end of the time and the end of the command end everything that it started. On macOS a small shell comes first, with a process group of its own in which it stays as long as anything runs; it also ends the group when the app is gone, however that happened. On Windows `taskkill /T` does it, and PowerShell ends what its command left running.
- **Known limits:** a program that makes a session of its own (`setsid`) leaves the group and is not ended; it does not hold up the answer. On Windows the same goes for a program whose parent has ended, and for a running command when the app itself is killed.

An answer has up to 100 rounds when it may change something, else 25.

## Tools from outside the app

`Talk::tools` is the list of what the model is told, and `Talk::begin` decides by the name who does it: the app's tools (`Delta::Uses`), or this file after a question. A tool of one of the person's [servers](servers.md#for-models-by-api) is the third case: always a question of the kind `Other`, which nothing allows beforehand, in every way of working.
