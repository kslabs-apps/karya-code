---
type: Specification
title: Extensions
description: The page in Settings that installs, switches, updates and uninstalls the five optional programs, where they come from, what is checked, and how they are packed and released.
tags: [extension, settings, security, updates, release]
---

# Extensions

[karya-browser](karya-browser.md), [karya-computer](karya-computer.md), [karya-voice](karya-voice.md), karya-connected ([Connected Computers](connected-computers.md)) and [karya-codesweep](karya-codesweep.md) are programs of their own. This page says how they get onto a computer and off it again; what each does and may do stands in its own page. Code: `src/extensions.rs` (no window), `src/extensions_view.rs` (the cards), `src/settings_view/` (the overview of Extensions and a page for each, [settings](settings.md)), `src/unpack.rs`, `scripts/pack-archives.mjs`. The [log helper](logs.md) comes with the app and has its card in the overview with them.

- **Off costs nothing.** They are not in the disk image or the installer. The app's start reads nothing of them. What is on the disk is read when Settings open and after each change, beside the window. Nothing is asked over the network before a click.
- **The app keeps no list of its own.** *Installed* is that the program and its `about.json` are in `<data>/extensions/<name>`. *On* is `enabled` of the entry in [`mcp.toml`](servers.md); for dictation it is `[voice]` in `settings.toml`, for Connected Computers `[connected]`, and for Karya CodeSweep `[codesweep]`, as no model gets them.
- **Every call asks under "Ask first" and "Allow file changes".** Under **Bypass** (D102), extension calls and the browser/computer helpers run without asking through the same `approver` (and turning Bypass off takes back unused approvals). While an entry's program is in `<data>/extensions`, it is shown under Extensions and not once more under the servers.

## Install

One thing at a time, with progress and Stop. An error leaves everything as it was: also the text of `mcp.toml` and, after a first install, no file for Chrome.

1. `mcp.toml` is read first. With a mistake in it, when it has to be changed and may only be read, or a server of the person's own with the name, it ends there and says so.
2. The list of checksums and its signature come from the release of **this app's version** (`v…`, else `mac-v…` or `windows-v…`), checked with the suite's keys by the same code as [updates](updates.md). If the release or the archive is not there, the card says that this version does not come with it yet.
3. There has to be room on the disk: twice the largest archive, 135 MB, and for a speech model what is missing of it and 500 MB more. Then the archive, at most 64 MB, with the system's `curl`, then its SHA-256.
4. Unpacked beside the place (`src/unpack.rs`): a plain tar without compression, so no package is needed. Only files and folders with simple names; a link, a way out, a name twice, or anything else is refused, and nothing is written over.
5. Looked at: `about.json` has the name and version; on the Mac the signature is whole, with the extension's own identifier and the certificate that signed the running app (a released app that cannot read its own certificate refuses); then the program is started once and has to answer (30 seconds at most). karya-computer is only asked about a file (`--look-at`): anything else would make macOS start Karya Computer. karya-voice, karya-connected and karya-codesweep are asked `--check` and answer with their name.
6. The entry is written, off, also in the place of one that an earlier install left; an update keeps the one that is there. Then the old one is put aside, the new one renamed into its place, and Chrome's file written. Only then the old one is deleted. If the app ends in the middle, the old one is put back when Settings open the next time.

**The file `mcp.toml` is the person's.** Its mode stays, and when it is a link, the file behind it is written. If they take out the entry of an installed extension, its switch writes it again. For dictation the program on the disk decides whether it is installed, not `settings.toml`.

**Update:** the same, by a click, when the version is another than the app's. The switch and the choices stay. Not while an answer runs and it is on.

**Uninstall:** not while an answer runs and it is on. The entry, Chrome's file (on Windows also its key), the log, `<data>/browser`, `<data>/voice` or `<data>/connected` (the paired computers, sealed), and the program. First the entry goes, so nothing stays on for a program that is half gone. While `.karya-<name>.gone` is there it was not finished: an older version never comes back then, and the card says that something is left and offers Uninstall, as it does for any other part. Never through a link, and an entry of the person's own stays. If it is not clear in the file what belongs to the extension, nothing is done. The card then names what only the person can remove: the extension in Chrome, and the line in the Mac's Accessibility list.

## The Mac's permission for karya-computer

[The trial](karya-computer.md#the-trial) showed that what Karya Code has, every program has that it starts, and that an app of its own keeps its own permission. So `Karya Computer.app` is started by macOS, and its own small program passes the lines on and checks the other end; the app has no part in this relay. The card says where the person allows it (System & App Protection Override, only the chosen apps, each with Ask First), and never to choose Bypass System Protections or to add Karya Code. "Check the permission", and turning it on, ask the program (`--permission`), which only looks. karya-voice has its own relay (`client.rs` in its crate).

`--look-at` gives an app as `com.apple.TextEdit@<32 characters>`, which stand for its signature. The whole entry goes into `mcp.toml`; a person reads only the id. Choosing an app again takes the place of every entry with that id, above all of one without a signature, which would let in any unsigned app that says it has this id. Remove takes away exactly the entry on whose line it stands.

## Dictation and Connected Computers run by themselves

Their program is started by the person or the app, not by an answer. Connected Computers is ended before it is installed, updated or uninstalled, the work waits up to 2.5 seconds for it to end, and afterwards it starts again if it is on and a computer is paired. Uninstalling turns it off, so that it comes again off. Dictation's program is started by the button. So it is ended before it is installed, updated, turned off or uninstalled, and before another model is fetched, and it cannot be started until that is done. On Windows a program that just ended may hold its files for a moment; the app waits up to 2 seconds.

## DEV builds

A DEV build has its own data folder, names (`Karya Computer (DEV).app`, `com.ks.code.dev.browser`) and Chrome extension ID (`extensions/chrome/dev.json`). It never asks a release: it takes the archives in `<data>/archives`, with the `SHA256SUMS` beside them and no signature. That code is in no released app's way, as the feature `dev` decides it.

On the Mac it writes Chrome's file into `<data>/chrome-for-tests`, for a Chrome started with `--user-data-dir` there, never into the person's. **On Windows Chrome finds a program by a key in the person's registry, one for all its folders** (`HKCU\Software\Google\Chrome\NativeMessagingHosts\...`). As approved by the owner for 1.3.1 (`Kind::Browser` in `ON_WINDOWS`), Windows builds write that user-only key on Install and Update, never by turning on or at a start, and delete it on Uninstall. Who installs Chrome later installs the helper once more. The step was verified on Windows with `reg.exe` (`add`, `query`, `delete`).

## Packing and releasing

```sh
cargo build --release -p ks-code-browser -p ks-code-computer -p ks-code-connected -p ks-code-codesweep -p ks-code-voice --features ks-code-browser/dev,ks-code-computer/dev
node scripts/pack-archives.mjs dev macos <folder>
```

| | |
|---|---|
| Name | `karya-<name>[-dev]-v<version>-macos-arm64.tar` or `-windows-x64.tar` |
| In it | the program (on the Mac an app bundle for computer and voice; browser and connected are a program signed with its own identifier, `com.ks.code.connected` or `com.ks.code.connected.dev`), `about.json`, the licences of exactly its crates; for the browser `browser-extension/`, the folder that Chrome loads, made by `scripts/pack-extension.mjs`. `Karya Computer.app` is made by `scripts/mac/make-computer-app.sh` |
| Refused | a browser program of the other variant, a program that needs the Visual C++ runtime |

`release.yml` builds them with the app, before the signing key is there, since a build script of any crate could use it. While it is there they are only signed and packed. It hands their names to the shared publish step, which sums, signs and attests them with the installers. A DEV rehearsal packs all four. **A production release packs only what two lines in `src/extensions.rs` name, `ON_THE_MAC` and `ON_WINDOWS`. On the Mac: browser, voice, computer, connected, codesweep. On Windows: browser, voice, computer, connected, codesweep.** The owner decides on more. The script reads the same lines; with none it packs nothing, and the release has the disk image and the installer alone. A test names what has to follow a change there: this page and the changelog.

What a release does not offer has no card, and the section does not speak of it. One that is installed from another version keeps its card, with its switch and Uninstall and without Update.

## Not there yet

- **Dictation:** changing a learnt correction on the page (export and import of the dictionary are there since 1.3.0, `src/voice_settings.rs`). Builds by `release.yml` include the speech engine (feature `engine`, needs CMake) on both the Mac and Windows since 1.3.1. An archive packed elsewhere may be without it, and dictation then says that it stopped.
- **Verified on Windows (1.3.1):** `karya-browser` tests and `--mcp`, the `reg.exe` user-only Chrome Native Messaging registry round (`add`, `query`, `delete`), `karya-voice` with `--features ks-code-voice/engine` (`ggml` present, no `vcruntime*.dll`), and `pack-archives.mjs prod windows`. Still not run end-to-end: downloading from a real release through the card, signature verification with the real suite certificate, and loading the unpacked extension inside a real Chrome on Windows.

## VS Code and Cursor (later)

The five installable optional extensions (`karya-codesweep`, `karya-browser`, `karya-voice`, `karya-computer`, `karya-connected`) are standalone Rust crates with zero dependency on `ks-code-core` or `ks-code-cli`, talking over plain stdio MCP or JSON so they can also ship later as VS Code and Cursor extensions (`.vsix`). **Karya Logs** (`ks-code-logs` in `Cargo.toml`) is a separate crate linked into the app today; it is not an installable extension yet. Nothing for VS Code or Cursor is built in 1.6.0.

- **Karya CodeSweep:** host-agnostic from day one — files and ranges in on stdin, structured JSON findings (with optional 1-based `line`, 1-based UTF-16 `col`/`end_col`, and UTF-8 byte `edit_span`) and edits out on stdout; no Karya paths, config files, or UI text inside the crate. VS Code's own API (`vscode.Position`) counts lines and columns from **0**, so the later VS Code wrapper converts (`line - 1`, `col - 1`).
- **Karya Browser, Voice, Computer, Connected:** remain standalone stdio binaries; when packaging them for VS Code / Cursor later, host-specific peer/app identifiers (`com.ks.code` checks in `karya-browser` and `karya-computer`) will be generalized to accept the hosting extension's identity.
