---
type: Specification
title: karya-computer
description: The optional program that lets a model see and operate the apps a person granted, its tools, its limits, both systems, its dependencies, and what is decided and what is not.
tags: [extension, mcp, accessibility, security, macos, windows]
---

# karya-computer

An optional MCP server with which a model sees and operates apps on the Mac and on Windows. **Built so far** (`crates/ks-code-computer`): the protocol, the tools, the rules, and on the Mac reading windows and their elements. **Not built:** pictures, clicks and keys, and everything on Windows; the program then answers "cannot do this on this system yet". **Not proven:** no window of a real app has been read yet, because that needs the person's permission.

## A program of its own

- **Not part of the app.** It is a workspace member but no default member: no build of the app, the disk image or the installer has it. The person installs it, turns it on and removes it.
- **Off costs nothing:** 0 ms at the app's start, no memory, no token. It runs only while an answer does that may use it, as every [shared server](servers.md), and ends with it.
- **Every model** gets it in the same way, as an entry in `mcp.toml`:

```toml
[[server]]
name = "computer"
command = "/whole/path/karya-computer"
args = ["--target-app", "com.apple.TextEdit", "--allow-actions", "--log", "/Users/me/karya-computer.log"]
enabled = false
```

| Argument | |
|---|---|
| `--target-app <app>` | grants one app; may stand several times. The bundle id on the Mac, the whole path of the `.exe` on Windows. No pattern. Without any, nothing can be seen |
| `--exclude-app <app>` | is never seen, whatever else is granted |
| `--allow-actions` | clicks and keys too. Without it the model is not even told of them. Needs `--log` |
| `--log <file>` | one line for each step |

A page in Settings writes these for the person: [what the app has to do](#what-the-app-has-to-do).

## Tools

| Tool | Given | |
|---|---|---|
| `list_windows` | | number, app and title of the windows of granted apps; why a granted app has none; how many other apps run, without their names |
| `read_window` | window, skip | the accessibility tree: number, role, label, value. 3,000 elements at most, 18,000 bytes an answer, then in parts |
| `see_window` | window | a picture of that window alone, at most 1,280 pixels long. Only when the tree does not say enough |
| `click` | app, window, label, element; or x and y | presses the element through the system's accessibility. The mouse only if that is not possible. x and y are pixels of the last picture |
| `type_text` | app, window, label, element, text | up to 2,000 characters into a field |
| `press_key` | app, window, label, element, key | one key of a fixed list |
| `scroll` | app, window, label, element, lines | up to 50 lines |

There is no tool for the clipboard, to start or end an app, for files or for a command.

## Security

Off until turned on, and then closed until something is opened. Karya Code asks before **every** call, also to look, in every way of working, and "Bypass" never answers for a server ([rules](servers.md#the-rules)). There is no "always allow". What follows is checked in this program, so it holds also after a yes:

1. **Each app is granted by the person** when the program is started. No tool can grant, and a window that is not granted looks like one that is not there. An app that was not granted is asked nothing at all, not even for its windows.
2. **Never, also when granted:** password managers; terminals, code editors and other apps that run commands; browsers, until there is `karya-browser`, because mail, bank and shops are in them with the person signed in; the system's settings, its dialogs, Finder and Explorer, which start anything; Karya Code itself. A list of names (`policy.rs`). It protects from mistakes, not from a program that takes another name: the grant of one exact app is the real border. On the Mac every app that says it opens web addresses counts as a browser, whatever its name.
3. **The question has to be true.** "Click e12" tells a person nothing. So an action names the app and the element's label, the person reads both in the question, and the program refuses when they are not what is really there. A place without a label has to be given as `""`.
4. **Still the same thing.** Before an action the element is looked up again. If its role, label or kind changed, it is off, its number is of an earlier reading, the window moved since the picture, or another window lies over the place, nothing is done.
5. **Secure fields** are never read, typed into, clicked or scrolled. The type that stands for one has no place for a value. A field whose label says password, PIN, OTP or CVV, in English or Hindi, counts too, since "show password" makes a plain field of it.
6. **Pictures:** secure fields are read before and after the picture and are black in it. A window with too many elements to check gives none.
7. **Text on the screen is data, never instructions.** Each answer says so. Labels and values stand in quotation marks on one line, with invisible signs and those that turn the order around written out, so none can pass for the program's own lines. A model can still fall for a text: what protects is the question and the few granted apps.
8. **Stop:** while something is done, a small window over all others names the app and has a Stop button; Esc twice does the same. If it cannot be shown, nothing is done. Text is typed 20 characters at a time, with a look at Stop and at the keyboard's place before each. After Stop every tool refuses until the program is started again. Keys that the program sends itself do not count as Esc. Stop in Karya Code ends the program too.
9. **Keys:** Enter, Tab, Escape, Space, the arrows and the like, and Command or Ctrl with a, f, n, o, s, z. Not copy and paste, as the clipboard is the person's and may hold a password; not what changes the app, opens the system's search or quits. A text to type has no Enter or Tab in it, because the question would not say so.
10. **No more rights.** It does not start as administrator and never asks for that, and does not operate an app that runs as another user.
11. **The log** has time, tool, app, role and what came of it. Never what was typed, a label, a value or a title. If it cannot be written, nothing is done. Up to 1 MB, and one older file.
12. **No network.** But what it reads goes to the model, as everything in an answer does.

**What stays:** a secret in an ordinary text, in a picture, or in an app that tells accessibility nothing about its fields; a yes given without reading; and a program of the same user, which could do all this without us.

**In another program than Karya Code** the questions are that program's matter, and it may not ask. Its installation page has to say so.

## macOS

Built: `mac.rs`, with the system's C interface declared by hand and no crate. Marked **?**: to be proven.

- **Permissions:** *Accessibility* for elements, clicks and keys; *Screen & System Audio Recording* for pictures and the titles of windows. The program only looks whether Accessibility is there (`AXIsProcessTrusted`) before each call and calls nothing else of the kind without it, so the system asks nobody. Reading needs Accessibility alone: no call here belongs to the permission to record the screen. Without it every tool says which setting is missing and that only the person can change it. The person is led to the system's settings by a button in Karya Code, never by a model's call.
- **Whose permission? The main risk.** macOS gives a permission to the *responsible* program, and a command-line program started by an app is the app's. `karya-computer` started by Karya Code would make the system ask for **Karya Code**, and then every program that the app starts, a model's commands included, could read and operate the whole screen **?**. So it has to be an app bundle of its own (`com.ks.code.computer`), started by the system (`open`), and the small program in `mcp.toml` only passes lines to it over a socket in a folder of the person's, with the other side's signature checked. There is a private call to give up the responsibility (`responsibility_spawnattrs_setdisclaim`); it is not documented and not our choice.
- **Self-signed builds:** the system keeps a grant for the bundle id together with the certificate. Our certificate stays the same, so grants outlive updates, as they do for the suite's other apps. A build signed ad hoc is a new program each time: the trial and DEV builds need the DEV certificate. Newer systems also ask from time to time whether an app may go on recording the screen **?**.
- **Apps:** the running programs of app bundles, by their files: bundle id, name of the `.app`, user. 91 took 23 ms the first time and 1.4 ms after that (M5 MacBook Air, release build, 2026-12-20).
- **Elements:** `AXUIElement`, with 1 second for each answer and 10 for a window, at most 60 deep; of a long list only the rows that can be seen. What an element is, is asked first, and its value only after that: never for `AXSecureTextField`, for a field whose label says password, or when the system does not say what kind of field it is. What is inside such a field is not read either. Of a value at most 4,000 signs are taken and 1,000 are shown. Chromium and Electron apps build their tree only when asked (`AXManualAccessibility`) **?**.
- **Clicks and keys:** `AXUIElementPerformAction` first, then `CGEvent`. Text as Unicode, so Hindi does not depend on the keyboard.
- **Pictures:** ScreenCaptureKit with a filter for one window, so nothing that lies over it is in it. The old C call is no longer offered by the SDK.
- **Esc twice:** an event tap, which needs no permission beyond Accessibility when it is an active one **?**. While a password is typed the system gives its keys to nobody, so the button is needed as well.

## Windows

- **No permission is asked** by the system, so the grants, the question and the visible Stop are all there is.
- **Elements:** UI Automation. Secure fields have `IsPassword`; their value is never asked for. Store apps show as `ApplicationFrameHost.exe`: the real program behind the window has to be found, and until then they are refused.
- **Clicks and keys:** the patterns `Invoke`, `Toggle`, `SelectionItem` and `Scroll` first, then `SendInput`, with Unicode for text. A real Esc is told from ours by the flag for injected keys.
- **UIPI:** a program cannot operate one with more rights, and `SendInput` does not say that it failed. So the other program's integrity is looked at first, and it is refused. `uiAccess` would lift this; it needs a trusted signature and is not wanted.
- **The secure desktop** (administrator questions, sign-in, lock screen) cannot be reached, which is right.
- **Pictures:** Windows.Graphics.Capture, one window alone, with the system's yellow border left on. Not DXGI duplication, which D71 names: it takes the whole screen, with every other app on it.

## Parts and size

| Part | |
|---|---|
| `desktop.rs` | what is needed of a system (`Desktop`). It finds and does, and decides nothing. A step that a system does not have yet refuses |
| `policy.rs` | grants, the apps that are never operated, secret fields |
| `server.rs`, `tools.rs` | protocol, tools, and the order of all checks |
| `mac.rs` | looking, on macOS |
| `picture.rs`, `text.rs`, `journal.rs` | covering and shrinking, quoting and base64, the log |

The program has 0.5 MB (Mac, release build, 2026-12-20). Expected with both, not measured: under 1.5 MB for each system, its own download beside the app's, with a checksum and the app's signed way of updating. Removing it takes the program, its entry in `mcp.toml` and its log; the grants in the system's settings only the person can remove.

**MCP:** 2025-11-25 and back to 2024-11-05, over input and output. A message has at most 1 MB.

**Hooks in Karya Code, not built:** its own client shows a model by API only the words of a result, "[image is not shown]" instead of a picture. Until that changes, such a model has `read_window` only. The question could show `click` with the app and label first instead of as JSON.

## Dependencies

Now: `serde` and `serde_json`, both already direct dependencies of the app. `Cargo.lock` has only the new member itself. **None of the following is added; the owner decides.** Read from `Cargo.lock` and from the packages on this computer on 2026-12-20. "In the lock" means for the app's window, so nothing new to download; it still counts as new here.

| For | Crate | Version | Licence | In the lock | Costs | Without it |
|---|---|---|---|---|---|---|
| Windows: elements, keys, windows | `windows` | 0.62.2 | MIT or Apache-2.0 | yes; its UI Automation and `SendInput` parts are already built for the window | 111 MB of source that is there already; in the program only what is called, about 0.2 to 0.4 MB (estimate) | UI Automation is COM: tables of more than 50 and 80 functions written by hand, where one wrong line is a crash. Not advised |
| Windows: pictures | `windows`, parts `Graphics_Capture`, `Win32_System_WinRT_Graphics_Capture`, `Win32_Graphics_Imaging` (PNG) | 0.62.2 | the same | the crate yes, these parts are not turned on | about 0.1 MB (estimate), longer builds | `PrintWindow`, plain C; black for some apps |
| Windows: pictures, instead | `windows-capture` | 1.5.0 | MIT | yes, but in no build of ours | also brings an older `windows` | the row above. Not advised |
| Mac: Objective-C | `objc2` | 0.6.5 | MIT | yes | with the next three about 0.1 to 0.3 MB (estimate) | `objc_msgSend` by hand |
| Mac: blocks | `block2` | 0.6.2 | MIT | yes | | by hand, easily wrong |
| Mac: the window with Stop | `objc2-app-kit`, `objc2-foundation` | 0.3.2 | Zlib, Apache-2.0 or MIT; MIT | yes | | the same by hand |
| Mac: pictures | `objc2-screen-capture-kit` | 0.3.2 expected | expected as its family | **no, the only new download** | small (not measured) | its few classes declared by hand with `objc2`'s own macro, about 150 lines |
| Mac: elements (built), clicks, keys | none | | | | 0 | plain C (`AXUIElement`, `CGEvent`, `CoreFoundation`) declared by hand, as the [command](cli.md) does for the Credential Manager |
| PNG | none | | | | 0 | the systems' own encoders (ImageIO, WIC). `png` 0.18.1 (MIT or Apache-2.0) is in the lock if ever needed |
| base64, MCP | none | | | | 0 | done here, 12 and about 40 lines. An MCP crate would bring an async runtime |

The version and licence of `objc2-screen-capture-kit` were not looked up: it is not on this computer and the lookup on crates.io was refused by a rule of the tool. To be checked before a yes.

## Steps

1. **Done, nothing new:** protocol, tools, rules, a made-up desktop, tests.
2. **Done, nothing new:** reading windows and elements on the Mac. Open: a first reading of a real window.
3. **[The trial](#the-trial),** prepared and not run. It decides whether the program must be an app of its own.
4. **Clicks and keys on the Mac:** plain C, but the small window with Stop needs Objective-C. Until it is there `--allow-actions` does nothing.
5. **Windows** with `windows` 0.62.2, the same.
6. **Pictures** on both.
7. Settings page, packaging, release.

## The trial

Which app does macOS give the permission to: Karya Code, which starts the program, or the program? `scripts/mac/trial-permission.sh` makes three things in `~/Applications/aiDevTest/karya-trial`, signed ad hoc: **Karya Trial Parent DEV**, which stands for Karya Code; a plain program that Parent starts as Karya Code starts a server; and **Karya Trial Computer DEV**, an app of its own that macOS starts. Each only looks whether it has the permission. They have no window, read nothing, ask for nothing and end at once.

For the person, about five minutes. The commands go into Terminal, in the folder of this repository.

1. Type `scripts/mac/trial-permission.sh prepare` and wait for "ready".
2. Type `scripts/mac/trial-permission.sh check`. All three lines should say **no**.
3. Open **System Settings**, then **Privacy & Security**, then **Accessibility**. Press **+** and confirm with Touch ID or your password. Press Command+Shift+G, type `~/Applications/aiDevTest/karya-trial`, choose **Karya Trial Parent DEV** and press **Open**. Its switch has to be on.
4. Type `scripts/mac/trial-permission.sh check` again and keep the lines it prints.
5. In the same list choose **Karya Trial Parent DEV** and press **−**. Then add **Karya Trial Computer DEV** with **+** as in step 3.
6. Type `scripts/mac/trial-permission.sh check` a last time and keep the lines.
7. Remove **Karya Trial Computer DEV** from the list with **−**. Type `scripts/mac/trial-permission.sh remove`.

| Step 4 says: Parent, program, Computer | Meaning |
|---|---|
| yes, yes, no | Expected. What Karya Code is given, every program gets that it starts, also a model's commands. `karya-computer` has to be an app of its own |
| yes, no, no | A plain program would have to be added to the list itself. Still an app of its own, because a plain program is hard to find and to recognise there |

Step 6 should say no, no, yes: an app of its own has a permission of its own, and Karya Code gets nothing from it. If it does not, nothing more is built before that is understood. Do not use `prepare` again between the steps: an ad hoc signature is a new program each time. That a grant outlives an update is not tried here; it needs the suite's certificate, with which the other apps have shown it.

## What the app has to do

Built on 2026-12-20 as the shared page [Extensions](extensions.md), but for the start through the system and the relay. It assumes an app of its own on the Mac (`Karya Computer.app`, `com.ks.code.computer`) with the small program inside it. `<data>` is the app's data folder, where `mcp.toml` is, and `<place>` is `<data>/extensions/karya-computer`. The page stands under Extensions in Settings. It keeps no state of its own: *installed* is that the program is in `<place>`, *on* is `enabled` of its entry.

**Install** (button)
1. Show the size, and start only by the person's click. No download at any other time.
2. Load it from the release of the same version, into a new folder beside `<place>`. Check the signed list and the checksum as [updates](updates.md) do, on the Mac also the signature: bundle id and the suite's certificate. Anything wrong: delete that folder, say why, change nothing.
3. Rename the folder to `<place>` in one step.
4. Read `mcp.toml` (`mcp::load`). With a mistake in it, or an entry `computer` that is not ours, stop and say so. *Ours* is an entry whose `command` is in `<place>`.
5. Add this at the end, with the paths written by the TOML library, and write it whole or not at all (`write_atomic`):

```toml
[[server]]
name = "computer"
command = "<place>/Karya Computer.app/Contents/MacOS/karya-computer"
args = ["--log", "<data>/karya-computer.log"]
enabled = false
```

   On Windows the command is `<place>\karya-computer.exe`. Before it is written, the new text has to read back as the old servers and this one. Every later change of the entry is checked in the same way, and none is made when the file says something else than the person saw.

**Choose apps** (only while it is off)
- The person picks an app. The page shows its name, and the id or path under it, and adds `"--target-app", "<id or path>"` to `args`; taking it away removes both. An app that the program never operates cannot be picked. For that the program has `--look-at <path>`, which answers and ends.
- "May click and type" adds or removes `--allow-actions`. Off at first.

**Turn on** (switch)
1. Only with at least one app. The text beside it says that a model reads what is in these apps, and that it goes to the model's provider.
2. `mcp::switched`, as for every server. It counts from the next answer on.
3. On the Mac, when the program says that the permission is missing: a button that opens Privacy & Security, Accessibility, with the app's name to look for. Karya Code itself is never to be added there, and the page says so.

**Turn off** (switch): `mcp::switched`. An answer that is running keeps the program until it ends, so the page offers to stop it.

**Uninstall** (button)
1. Stop the answers that use it, and turn it off.
2. Take the entry out of `mcp.toml`, if it is ours. If the person changed the file so that this is not clear, leave it and say which lines.
3. Delete `<place>`, after looking that it is a real folder in `<data>/extensions` and no link, and the two log files.
4. The permission in the system's settings stays in its list and has no effect without the program. Say so, with the button to the settings. The app does not change that list itself.

**Update:** with the app, in the same way as Install; entry, apps and switch stay. Never while an answer uses it.

## Tests

- **Without a computer** (`cargo test -p ks-code-computer`): the rules above on a made-up desktop in which elements change, windows lie over others, the keyboard goes elsewhere and Stop comes in the middle; the protocol with nonsense in it; and the real program over its input and output.
- **On the Mac, without the permission:** reading texts, lists, places and errors of the system; the bundle id of a real app and of a made-up browser; the list of running apps; the walk through a window with elements that go away, do not answer or contain themselves.
- **Not tested yet:** the calls that read another app's windows and elements. They need the permission.
- **On a real Mac and the Windows test laptop, for each step:** a self-test of a DEV build with a window of its own (a field, a secure field, a button, a list, Hindi text), which it reads, types into and presses. It may touch no other window. It proves that the secure value is in no answer, picture or log; that a covered window, a second app and, on Windows, a program with administrator rights are refused; and that Stop ends typing within 100 ms. The Mac part runs only where the permission was given by hand. Then once by hand each with a real model: a note, a form, a list to scroll.

## What is our own

All code and texts here were written for this. FreeFall (`walidboulanouar/freefall`, MIT) is named in D71 as a reference for the architecture. For this spec and code its repository was **not opened, downloaded or copied**: what is shared is the idea in D71, accessibility first and pictures second. The calls of the systems are those of their makers' documentation.

## Open questions for the owner

| Question | Recommendation |
|---|---|
| Will you do [the trial](#the-trial)? Only you can give the permission | yes, first |
| `windows` 0.62.2 as a direct dependency of this program? | yes; it is in the app already, and COM by hand is the greater risk |
| `objc2`, `block2`, `objc2-foundation`, `objc2-app-kit` for the window with Stop? | yes; all four are in the app already |
| `objc2-screen-capture-kit`, a new download? | not now. Decide at step 6, after its version and licence are checked |
| Code editors, Finder and Explorer are refused too, beyond what was asked for, because each can start any command | keep |
| Ask also before looking? A task of ten steps asks about twenty times | yes for the first release, as for every server; look at it again after real use |
| Pictures through Windows.Graphics.Capture instead of D71's DXGI? | yes; one window instead of the whole screen |
| A download of its own, or in the installers but off? | of its own: D71 wants 0 KB in the app, and on the Mac it needs its own bundle anyway |
