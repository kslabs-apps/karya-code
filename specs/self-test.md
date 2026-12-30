---
type: Specification
title: Self-test
description: The built-in self-test of a DEV build, its steps, why it never takes the focus, what it leaves unproven, and how a production build is shown to have none.
tags: [testing, self-test, dev, gpui]
---

# Self-test

A DEV build made with the feature `ks-selftest` tests itself, by the suite's contract (ks-utility `specs/self-test.md`): one result line, the steps of `selftest-required.json`, exit code 0 only for a PASS.

```bash
cargo build --features ks-selftest
npm ci
node node_modules/ks-utility/typescript/tools/run-selftest.mjs target/debug/ks-code --app ks-code --required selftest-required.json
```

Code: `src/selftest.rs`. The first process only watches. It starts the same program again for each part, with a temporary folder as data folder, so closing, starting again and being killed are the real thing. The app's own data folder is never opened.

| Part | Steps |
|---|---|
| first | a first start at a saved window place; a project; a Hindi question and its answer; another model in the middle of the thread; search; both themes; both languages; another window size |
| second | the same threads, look, window size and position; a second copy of the app is refused |
| crash | killed while a long answer arrives |
| after | the cut turn is marked as interrupted, goes on with "Continue" (once, also when pressed twice), and the thread goes on |
| away | the window is closed while an answer is written: the app stays, the whole answer arrives, and then the app ends by itself |
| lost-key | started without the key: a window says so, and the ledger stays byte for byte the same |
| all | right after the kill, nothing typed or answered can be read in any file of the folder, the WAL included (`nothing-readable`); the window is never active (`no-focus`); nothing is left in the temp folder (`clean-up`) |

**A PASS needs every step.** Each part must report exactly its steps, in order, and then end without an error; how it ended alone proves nothing. An app without a window, or one that ends early, is a FAIL with the reason. `tests/selftest_fails.rs` makes both happen (`KS_CODE_SELFTEST_FAULT`), and a unit test keeps the parts equal to `selftest-required.json`.

**The real key store is never touched.** The first part makes a key and hands it to the watching process, which gives it to the next parts through their environment. What that leaves open is in [encryption](encryption.md).

The real store has a check of its own, for a person's own computer and never for CI: `KS_CODE_KEY_STORE_CHECK=1` on the same DEV build. One process makes a key and a ledger in a temporary folder, a second one reads both, removes the key and sees that it is gone. It opens no window and prints `KEY_STORE PASS`.

Keys go through the app's key bindings and the system's text input. Between the parts the saved window place has to stay exactly the same: a window that grows by its title bar with every start fails here.

## No focus

- **macOS:** the app has no Dock icon and no menu bar (`WindowingRequest::Headless` sets the accessory policy before the app starts), never activates, and its window is a real one that is never ordered to the screen. Checked from outside with the system's window list: every window of the run was off screen.
- **Windows:** a window that was never shown has no place there, so it has to be shown, without being activated. That only happens with `KS_CODE_SELFTEST_SHOW=1`, which the round on the Windows test laptop sets. Without it the self-test fails at once and opens nothing, so it cannot cover the work of a person. `WindowingRequest::Headless` must not be used there: despite gpui's documentation it forbids every window (CD-002). Nor must gpui's `Window::resize`, which the app itself never calls: on Windows it activates the window (CD-003). The test changes the size from outside instead, through a hidden PowerShell that calls `SetWindowPos` with `SWP_NOACTIVATE`. The check is the same everywhere, also on a CI computer: the window must not become the active one even of its own process, which is stricter than not being in front.

## By hand: the hidden app

`KS_CODE_SELFTEST_PART=away-live` with `KS_CODE_SELFTEST_FOLDER=<empty folder>` shows a real window in front, closes it after 10 seconds in the middle of a long answer and prints each second how much was written, until the app ends by itself (about 2 minutes). While something runs it also says how long a wait, some computing and a child program take. `KS_CODE_SELFTEST_ONCE=1` asks one long answer instead of two. `KS_CODE_SELFTEST_SLEEPY=1` leaves out the call that keeps the computer awake, to compare. On macOS start it through the app bundle (`open -n --stdout … --env …`), else the system does not treat it as an app.

## Not proven by it

- What the screen shows: nothing is looked at, so a failure has no screenshot. `tests/pictures.rs` draws the window ([window](shell.md)).
- The menu bar, the system's folder dialog (the step begins with its answer), a real input method, a screen reader, full screen, and more than one display.
- Being in front: focus rings and keys while another app is active, and activation itself.

## None in production

`ks-selftest` turns on `dev`; neither is on by default. `scripts/check-production.mjs` searches the finished program for the self-test's variables, the test provider's texts and the DEV name and identity, and with `--dev` proves that a DEV program has all of them, so the search itself is known to work.
