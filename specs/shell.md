---
type: Specification
title: Window
description: The gpui window (projects and threads, conversation, composer, settings), its keys, text field, languages, themes, stored settings and how it is tested without taking the screen.
tags: [gpui, window, composer, accessibility, hindi, settings]
---

# Window

Code: `src/`. What is stored and what a model is asked is in `crates/ks-code-core` ([ledger](ledger.md), [context](context.md), [providers](providers.md)); the window only shows it. Everything a person does is written to the ledger first and then read from it again.

| File | What it does |
|---|---|
| `app.rs` | start, keys, macOS menu bar, the window when the ledger cannot be opened |
| `shell.rs` | sidebar, conversation, composer, running turns |
| `settings_view/` | the Settings page: a rail of sections and the one that is shown ([settings](settings.md)) |
| `files_view.rs` | the project's files, the preview and git's line ([files](files.md)) |
| `field.rs` | the text field; what is typed is in `ks-code-core/src/edit.rs`, which knows no window |
| `place.rs` | where the window was and where it opens |
| `keys.rs` | the ledger's key in the Keychain (through `own_key.rs` of `ks-code-cli`) or the Credential Manager, and the models' keys encrypted with it |
| `settings.rs` | `settings.toml`, the data folder, name and identity |
| `strings.rs`, `theme.rs` | texts (`lang/*.json`), colours, fonts |

## Two variants

| | Production | DEV (feature `dev`) |
|---|---|---|
| Name | Karya Code | Karya Code DEV |
| Data folder | `com.ks.code` | `com.ks.code.dev` |
| Providers | none yet: the window says so in place of the composer | the test provider ([providers](providers.md)) |

The folder is in `~/Library/Application Support` (macOS, readable only by the user) or `%LOCALAPPDATA%` (Windows). It holds the encrypted `conversations.db` ([encryption](encryption.md)) and `settings.toml`: language, theme, last model, last thread, window place. A settings file that cannot be read is renamed to `settings-unreadable.toml`, not overwritten.

## Behaviour

- **Open folder** makes a project, or opens the one it already has, with a new thread. A thread nobody wrote in yet is used again instead of a second empty one.
- **Turns run in the background**, also in several threads at once; a dot marks them in the sidebar. Stop keeps what had arrived. After a crash the ledger marks it as interrupted; the end of the open chat then has **Continue**, which sends one short question and never does so by itself.
- **Without the window** (`src/background_view.rs`): closing it while something runs hides the app (macOS) or minimises it (Windows), with a system notice. "Something runs" is an answer, a helper, a summary, a chain, a review, CodeSweep, an extension that is installed or a `!` command (`Shell::works`). A question beside the chat (`/btw`) is not: its answer is never kept. Coming back is only showing the same window. Closing it once more, and Quit, ask: keep going, stop and quit, or go on in the background. A question waits and is never answered by itself, also the ones about a provider or the project's rules, which are only in memory; with the notices switched off the window comes back for it. When nothing has run for 30 seconds, nobody is waited for and no text is unsent or left in the queue, the app ends by itself, but never while its window is in front. There is no second program: a crash or a restart of the computer still ends the work.
- **The computer stays awake** while an answer or a helper works (`awake.rs`), not while one only waits for the person. The screen may go dark; a closed lid means sleep. On macOS the same call keeps the hidden app at full speed: without it, and also with `NSActivityUserInitiated` alone, a wait of 25 ms takes about 85 ms from some 20 to 50 seconds after hiding (measured with `away-live`, [self-test](self-test.md); computing is not slowed). `NSActivityLatencyCritical` prevents that, and it ends with the last answer.
- **Quit from the Dock, logging out and restarting** never ask, so they are never held up: the answer is cut off, is marked as interrupted and has Continue at the next start. Only "Stop & Quit" marks it as stopped by the person. gpui has no way to ask there.
- **The hint** beside the buttons of the composer ("Shift+Enter: new line") is there whole or not at all, at every width.
- **Model** is chosen under the composer and belongs to the thread; a new thread gets the last one chosen. When a thread's model is not in this build, nothing is sent until the person chooses another.
- **A failed turn** says why in words (`problem.*`), not with the provider's raw text; only a reason a newer version wrote, which this one has no words for, is shown as it is stored.
- **The ledger cannot be opened** (another copy is open, a newer version wrote it, it is broken, or its key is missing, refused or wrong): a window says which, and nothing is changed. The window opens only after the system has given the key.
- **No window can be opened** (no usable graphics, or a process that may not show windows): the reason goes to the error output and to `no-window.txt` in the data folder, which Windows then shows in Notepad, and the app ends with exit code 1.

## Keys

`Cmd` on macOS is `Ctrl` on Windows.

| Key | Does |
|---|---|
| Enter / Shift+Enter | sends / new line |
| Esc | closes the list, the error or the settings; otherwise stops the answer |
| Cmd+N, Cmd+O, Cmd+F, Cmd+, | new thread, open folder, search, settings |
| Cmd+Shift+E | chats or files in the sidebar |
| Ctrl+Tab, Ctrl+Shift+Tab | next, previous thread |
| Cmd+. | stops the answer |
| Tab, Shift+Tab | next, previous control; Enter or Space uses it |

Every control has a role and a name for a screen reader and a focus ring of 2 px.

## Hindi in the text field

Rows, cursor and clicks use akshar boundaries from `ks-code-core`, not gpui's own hit test, which lands inside an akshar when a matra is drawn before its letter ([spike](spike-gpui-devanagari.md)). An arrow or a delete takes a whole akshar. Text of an input method is underlined until it is finished and is undone in one step.

## Window place

Size, position, display and maximized or full screen come back. A window always opens inside the usable area of a display: one that was on a display that is gone opens in the middle of the main one.

## Tests, without taking the screen

- `src/shell_test.rs` types, clicks and reads the accessibility tree in gpui's test window.
- `field.rs` is tested with the real macOS fonts.
- `tests/pictures.rs` draws the window in both languages and themes into pictures, with the real fonts and the GPU but without a window. `KS_CODE_PICTURES=<folder> cargo test --test pictures` keeps them for a look by eye.
- `tests/hindi_shaping.rs` is the spike's shaping check.

## Limits of this version

- A text that is written but not sent is kept while the app runs, not after it.
- Text in a conversation cannot be selected; **Copy** takes a whole message.
- Of Markdown only code blocks are drawn, without colours.
- The ledger can rename and archive a thread; the window cannot yet.
- The sidebar draws every thread, so it has to be measured before there are thousands.
- Settings apply to one window; there is one window.
