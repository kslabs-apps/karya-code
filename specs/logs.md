---
type: Specification
title: The log helper
description: The extension that puts debug logs on the right line and lists, comments, removes and renumbers them, and how an extension is kept out of the app.
tags: [extension, logs, tree-sitter, cli]
---

# The log helper

An extension that comes with the app and can be switched off or uninstalled in Settings, under Extensions. Our own design and code.

`crates/ks-code-logs` builds `karya-logs`, a program beside the app. It reads one request as JSON, answers, and ends; nothing of it runs or is loaded otherwise. The app has only the types of what is said (`src/logs.rs`), the page (`src/logs_view.rs`) and the words. The grammars are in the helper alone: 5.5 MB on the Mac, and 10.6 MB for the app without them (2026-12-19, DEV). Measured 2026-12-20, release profile of the Mac: `opt-level = "s"` or `"z"` for the helper (alone, or with the grammar crates) makes it larger, 5.50 MB to 5.57 to 5.73 MB, because its size is the grammars' tables and not code; so the profile stays as it is. Fat LTO with one code unit takes it to 5.43 MB (1.4% less), which only a tag build could use.

Uninstalling takes away everything that shows or stores something of it. The program file itself stays in the app, because taking a file out of a signed Mac app breaks its signature; it is never started.

## What it does

| In a terminal | In the window | |
|---|---|---|
| `karya logs add src/a.js:12 total` | the first field | a log for the name that stands on that line |
| `karya logs [list <words>]` | the list and its search | the project's logs |
| `karya logs comment`, `uncomment`, `remove` | the buttons, with the number of logs they act on | all, or `<file>`, or `<file>:<line>` |
| `karya logs renumber` | Renumber | numbers from 1 in every file, and the right lines in the texts |
| `karya logs undo` | Undo the last change | one step back |
| `karya logs check` | | exit code 1 when its logs are staged for a commit; made for a pre-commit hook, which the person sets up |

JavaScript, TypeScript (with JSX), Python and PHP. A log looks like `console.log("[karya 3] a.js:12 total() x:", x);`, and `[karya ` is how the helper knows its own. A chosen text for it, several names at once and a shortcut come with the editor.

## Where a log goes

The place comes from the syntax tree (`tree-sitter`), so also in nested calls:

- behind the statement that the name is in, over all of its lines;
- before `return`, `throw` and `raise`, and before an `if`, `while`, `switch` or `with` whose head only reads the name;
- at the start of the body for what its head makes: parameters, loop variables, caught errors, `with … as`, an assignment in a condition. A docstring and `"use strict"` stay first.

There is no place, and nothing is written, for a name that only exists inside an expression (`b => b + 1`), for a class field or a type, and for a call, which would run twice.

## What it never does

- It removes or comments only its own logs, unless the person asks for all. `console.error` and `console.warn` are no debug logs to it.
- Another log stays when its arguments do more than read (`console.log(next())`). Where the code needs a statement, `;` or `pass` takes its place.
- A result that the grammar reads worse than the file before is not written.
- Nothing outside the project, also through a link; nothing that git ignores; no file over 1 MB.
- Undo is refused when a file was changed since. What it needs is written before the first file is touched, in the app's folder, and goes with the extension.

## Speed

A list of 3,000 TypeScript files with 120,000 logs: 1.5 to 2.0 s. Adding one log: 31 ms. (M5 MacBook Air, release build, 2026-12-19, made-up files.) The window never waits for it.
