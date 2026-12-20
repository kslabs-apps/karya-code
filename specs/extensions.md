---
type: Specification
title: Extensions
description: The page in Settings that installs, switches, updates and uninstalls the three optional programs, where they come from, what is checked, and how they are packed and released.
tags: [extension, settings, security, updates, release]
---

# Extensions

[karya-browser](karya-browser.md), [karya-computer](karya-computer.md) and [karya-voice](karya-voice.md) are programs of their own. This page says how they get onto a computer and off it again; what each does and may do stands in its own page. Code: `src/extensions.rs` (no window), `src/extensions_view.rs` (the cards), `src/unpack.rs`, `scripts/pack-extensions.mjs`. The [log helper](logs.md) comes with the app and has its line below them.

- **Off costs nothing.** They are not in the disk image or the installer. The app's start reads nothing of them. What is on the disk is read when Settings open and after each change, beside the window. Nothing is asked over the network before a click.
- **The app keeps no list of its own.** *Installed* is that the program and its `about.json` are in `<data>/extensions/<name>`. *On* is `enabled` of the entry in [`mcp.toml`](servers.md); for dictation it is `[voice]` in `settings.toml`, as no model gets it.
- **Every call asks,** also with Bypass, as for every shared server. While an entry's program is in `<data>/extensions`, it is shown as a card and not once more under the servers.

## Install

One thing at a time, with progress and Stop. An error leaves everything as it was.

1. `mcp.toml` is read first. With a mistake in it, or a server of the person's own with the name, it ends there and says so.
2. The list of checksums and its signature come from the release of **this app's version** (`v…`, else `mac-v…` or `windows-v…`), checked with the suite's keys by the same code as [updates](updates.md). If the release or the archive is not there, the card says that this version does not come with it yet.
3. The archive, at most 200 MB, with the system's `curl`, then its SHA-256.
4. Unpacked beside the place (`src/unpack.rs`): a plain tar without compression, so no package is needed. Only files and folders with simple names; a link, a way out, a name twice, or anything else is refused, and nothing is written over.
5. Looked at: `about.json` has the name and version; on the Mac the signature is whole, with the extension's own identifier and the certificate that signed the running app; then the program is started once and has to answer (30 seconds at most).
6. The old one is put aside, the new one renamed into its place, and then Chrome's file and the entry (off) are written. Only then the old one is deleted. If the app ends in the middle, the old one is put back when Settings open the next time.

**Update:** the same, by a click, when the version is another than the app's. The switch and the choices stay. Not while an answer runs and it is on.

**Uninstall:** not while an answer runs and it is on. The entry, Chrome's file (on Windows also its key), the log, `<data>/browser` or `<data>/voice`, and the program. Never through a link, and an entry of the person's own stays. If it is not clear in the file what belongs to the extension, nothing is done. The card then names what only the person can remove: the extension in Chrome, and the line in the Mac's Accessibility list.

## DEV builds

A DEV build has its own data folder, names (`Karya Computer DEV.app`, `com.ks.code.browser.dev`) and Chrome extension ID. It never asks a release: it takes the archives in `<data>/archives`, with the `SHA256SUMS` beside them and no signature. That code is in no released app's way, as the feature `dev` decides it.

On the Mac it writes Chrome's file into `<data>/chrome-for-tests`, for a Chrome started with `--user-data-dir` there, never into the person's. On Windows Chrome has one key for all its folders: there the DEV build adds a key with the DEV name, which the released extension does not ask for, and uninstalling removes it.

## Packing and releasing

```sh
cargo build --release -p ks-code-browser -p ks-code-computer -p ks-code-voice --features ks-code-browser/dev
node scripts/pack-extensions.mjs dev macos <folder>
```

| | |
|---|---|
| Name | `karya-<name>[-dev]-v<version>-macos-arm64.tar` or `-windows-x64.tar` |
| In it | the program (on the Mac an app bundle for computer and voice), `about.json`, the licences of exactly its crates; for the browser `browser-extension/`, the folder that Chrome loads |
| Refused | a browser program of the other variant, a program that needs the Visual C++ runtime |

`release.yml` builds and packs them after the app is signed and before the keychain goes, and hands their names to the shared publish step, which sums, signs and attests them with the installers. A DEV rehearsal packs all three. **A production release packs only what `IN_A_RELEASE` in the script names: today the browser helper.** Dictation has no engine, and karya-computer waits for the trial of whose permission it uses.

## Not there yet

- **Dictation:** the microphone button, its key, the dictionary's page and the connection to the program. A model can be fetched, and nothing uses it.
- **karya-computer on the Mac** is started by Karya Code, so macOS may take Karya Code for the responsible program. The start through the system and the relay of its spec are not built.
- Free space is not looked at before a download; a full disk ends it with an error.
- **Never run:** a download from a real release, the signature check with the real certificate, the steps in a real Chrome, `reg.exe`, and anything of this on Windows.
