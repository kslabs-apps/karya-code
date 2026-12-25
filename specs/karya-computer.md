---
type: Specification
title: karya-computer
description: The optional program that lets a model see and operate the apps a person granted, its tools, its limits, both systems, its dependencies, and what is decided and what is not.
tags: [extension, mcp, accessibility, security, macos, windows]
---

# karya-computer

An optional MCP server with which a model sees and operates apps on the Mac and on Windows. The code is in `crates/ks-code-computer`.

| | Windows | Mac |
|---|---|---|
| Reading windows and their elements | built, proven on the test laptop with windows of its own | built, **never tried on a real window**: needs the person's permission |
| Clicks, keys, the window with Stop | the same | built, **never tried**, for the same reason |
| An app of its own | not needed | built, proven without the permission |
| Pictures | not built | not built |

**No release offers it yet, on either system** ([what a release offers](extensions.md#packing-and-releasing)). The owner decides; the Mac also waits for [its open points](#before-a-release-for-the-mac).

## A program of its own

- **Not part of the app.** It is a workspace member but no default member: no build of the app, the disk image or the installer has it. The person installs it, turns it on and removes it.
- **Off costs nothing:** 0 ms at the app's start, no memory, no token. It runs only while an answer does that may use it, as every [shared server](servers.md), and ends with it.
- **Every model** gets it in the same way, as an entry in `mcp.toml`:

```toml
[[server]]
name = "computer"
command = "/whole/path/karya-computer"
args = ["--target-app", "com.apple.TextEdit@<signature>", "--allow-actions", "--log", "/Users/me/karya-computer.log"]
enabled = false
```

| Argument | |
|---|---|
| `--target-app <app>` | grants one app; may stand several times. On the Mac the bundle id, `@` and 32 letters and digits that stand for its signature; on Windows the whole path of the `.exe`. `--look-at` gives it. No pattern. Without any, nothing can be seen |
| `--exclude-app <app>` | is never seen, whatever else is granted |
| `--allow-actions` | clicks and keys too. Without it the model is not even told of them. Needs `--log` |
| `--log <file>` | one line for each step |
| `--language en` or `hi` | of the window with Stop. English if it is not said |

Two more ways to start it are for the page in Settings. Each prints one line of JSON and ends:

| Start | Answer |
|---|---|
| `--look-at <path>` | `{"app": what to grant or null, "never": reason or null}`: which app that is, and why it is never operated. No app is started or asked |
| `--permission --target-app <app> …` | `{"permission": true or false, "apps": {id: true, false or null}}`. `null`: this system has no permission for single apps. `false` for an app may also mean that the system asks first **?**. Looks only, the system asks nobody |

A page in Settings writes these for the person: [what the app has to do](#what-the-app-has-to-do).

## Tools

| Tool | Given | |
|---|---|---|
| `list_windows` | | number, app and title of the windows of granted apps; why a granted app has none; how many other apps run, without their names |
| `read_window` | window, skip | the accessibility tree: number, role, label, value, and `which` and `where` if the label does not say which one it is. 3,000 elements at most, 18,000 bytes an answer, then in parts |
| `see_window` | window | a picture of that window alone, at most 1,280 pixels long. Only when the tree does not say enough |
| `click` | app, window, label, element; or x and y | presses the element through the system's accessibility. The mouse only if that is not possible. x and y are pixels of the last picture |
| `type_text` | app, window, label, element, text | up to 2,000 characters into a field |
| `press_key` | app, window, label, element, key | one key of a fixed list |
| `scroll` | app, window, label, element, lines | up to 50 lines |

Click, type, key and scroll also take `which` and `where`, as `read_window` gave them ([why](#security), 3).

There is no tool for the clipboard, to start or end an app, for files or for a command.

## Security

Off until turned on, and then closed until something is opened. Under "Ask first" and "Allow file changes", Karya Code asks before **every** call, also to look, in every way of working. Under **Bypass** (D102), calls are approved through the same `approver` while macOS's own permission windows and app selection stay intact. There is no "always allow". What follows is checked in this program, so it holds also after a yes:

1. **Each app is granted by the person** when the program is started. No tool can grant, and a window that is not granted looks like one that is not there. An app that was not granted is not asked for its windows or what is in them. Windows and macOS themselves do tell the program which window is in front, what lies at a place and where the keyboard is, and may ask that app for it; the program takes no more from the answer than whose it is.
2. **Never, also when granted:** password managers; terminals, code editors and other apps that run commands; browsers, until there is `karya-browser`, because mail, bank and shops are in them with the person signed in; the system's settings, its dialogs, Finder and Explorer, which start anything; Karya Code itself. A list of names (`policy.rs`). **Such a list is never complete:** an app that is not on it, or a copy with another name, is not refused. It protects from mistakes; the grant of one exact app is the real border. On the Mac every app that says it opens web addresses counts as a browser, whatever its name.
3. **The question has to be true.** "Click e12" tells a person nothing. So an action names the app and the element's label, the person reads both in the question, and the program refuses when they are not what is really there. A place without a label has to be given as `""`. If several have the same label, or it is in a row, the action also says `which` of how many (`1 of 2`) and `where`: the first six texts of its row, 60 signs of each. The number is ours and has a field of its own, so no text of the app can pass for it, and neither is cut again. Without them, or with wrong ones, nothing is done and the answer says the right ones. Labels that look the same after they are cut count as the same. In a table without texts only the number tells them apart.
4. **Still the same thing.** Before an action the element is looked up again, and **once more after the window with Stop is there**, which may take up to two seconds. If its role, label or kind changed, the texts of its row changed, it is off, its number is of an earlier reading, the window moved since the picture, or another window lies over the place, nothing is done. A click of the mouse goes to where the element is then, and only if what lies there is that very element, not one with the same name, and nothing that came into it with words of its own or that can be pressed. A place in a picture counts only until another window is read. Between the last look and the press some milliseconds stay, in which an app can still change: no system can press "only if".
5. **Secure fields** are never read, typed into, clicked or scrolled. The type that stands for one has no place for a value. What holds other elements gets no value at all, because a document's value can be all its text, secure fields included; so some lists to choose from and search fields show none. For a key or a click, what is really there is looked at, and everything from it up to what was read: typing needs the very element that was read, so a password field that came into it later gets no key. A field whose label speaks of a password, PIN, one-time, recovery or verification code, card number or key counts too, in English, Hindi and the words of some other languages, since "show password" makes a plain field of it. A word that is not on that list is not known.
6. **Pictures:** secure fields are read before and after the picture and are black in it. A window with too many elements to check gives none.
7. **Text on the screen is data, never instructions.** Each answer says so. Labels and values stand in quotation marks on one line, with invisible signs and those that turn the order around written out, so none can pass for the program's own lines. A model can still fall for a text: what protects is the question and the few granted apps.
8. **Stop:** while something is done, a small window over all others names the app and has a Stop button; Esc twice within 0.6 seconds does the same. It is on the screen where most of the app's window is. Right before every press, click, key and piece of text the program looks whether any other window lies over any part of it, also one that lets clicks through. If so it goes to the front once, and if it is covered again 0.05 seconds later nothing is done. What covers it between two looks is not seen. Text is typed 10 characters at a time, with a look at Stop and at the keyboard's place before each. After Stop every tool refuses until the program is started again. Keys that the program sends itself do not count as Esc. While the person holds a key or a mouse button, nothing is sent. Stop in Karya Code ends the program too.
9. **Keys:** Enter, Tab, Escape, Space, the arrows and the like, and Command or Ctrl with a, f, n, o, s, z. Not copy and paste, as the clipboard is the person's and may hold a password; not what changes the app, opens the system's search or quits. A text to type has no Enter or Tab in it, because the question would not say so.
10. **No more rights.** It does not start as administrator and never asks for that, and does not operate an app that runs as another user.
11. **The log** has time, tool, app, role and what came of it. Never what was typed, a label, a value or a title. If it cannot be written, nothing is done. Up to 1 MB, and one older file.
12. **No network.** But what it reads goes to the model, as everything in an answer does.

**What stays:** a secret in an ordinary text, in a picture, or in an app that tells accessibility nothing about its fields; a yes given without reading; and a program of the same user, which could do all this without us.

**In another program than Karya Code** the questions are that program's matter, and it may not ask. Its installation page has to say so.

## macOS

Built: `mac.rs`, with the system's C interface declared by hand and no crate. Marked **?**: to be proven.

- **The permission, and how far it goes.** Since macOS 27.3 the setting for this is **Privacy & Security, System & App Protection Override**. The person chooses there, and only the person:

| Choice | What Karya Computer could do then |
|---|---|
| **Choose apps**, each with **Ask First** | control only these apps, and the system asks. **This is what we recommend** |
| the same, with At Any Time | control these apps without the system asking. Karya Code still asks for every call |
| **Bypass System Protections** | in Apple's words "fully control your Mac and apps": every window, also in the background, every keystroke, and through the apps all data. **We never ask for this, and say so** |

  Even in one chosen app it may read and change everything that the person could. There is no smaller permission for only reading: Apple's choice is by app, not by reading or clicking. That `--allow-actions` is off limits this program by its own rules, not by the system's.
- **Not "Accessibility".** Since 27.3 that page is for apps that help people with a disability, such as screen readers and voice control. Apple gives them an entitlement, whose details are not out yet. Apple's developer support says that a product which uses the same functions for something else cannot have it. Karya Computer is such a product, so it does not ask for it and does not call itself an assistive tool.
- **What the program looks at.** `AXIsProcessTrusted` is true as soon as *one* app may be allowed, so it proves nothing about another. For one app there is `AXIsProcessTrustedWithOptions` with `kAXTrustedCheckOptionTargetBundleIdentifier` (SDK 27.3, looked up when it runs, so older systems work). Its header calls the answer a hint: each app decides at each request, and one that is not allowed fails with `kAXErrorAPIDisabled`. So the request itself decides. A refused app is said to be refused, and the other granted apps go on. With Ask First the system does not ask by itself: on macOS 27.3 on 2026-12-21 the first `list_windows` for TextEdit, granted with Ask First, failed with `kAXErrorAPIDisabled` and no question came, and `--permission` said no for it ([CD-025](issues.md)). The header says that only `kAXTrustedCheckOptionPrompt` together with the app makes the system ask about it. So, as its own app and only after the person's yes in its window, when the first look at a granted app is refused, the program makes the system ask about that one app, once for each start, and looks again for up to 45 seconds until it is allowed. It never does so outside of its app, for an app that was not granted, or for all apps, and `--permission` still only looks. Whether the question comes for an app without a Dock icon that was started in the background, and how long a yes counts, is to be seen on the Mac **?**.
- **Keys and the mouse** have a look of their own (`CGPreflightPostEventAccess`); without it no event is sent. Esc twice needs that the system tells of keys (`CGPreflightListenEventAccess`). If it does not, the window names only the button. The limited choice (single apps, macOS 27.3) gives neither: the system takes both from the permission for all apps (seen on the owner's Mac 2026-12-21, CD-029). They are never asked for (`CGRequestPostEventAccess` would be the whole Mac). Then everything goes through accessibility, to the app that was read: press (`AXPress`), a text typed as `AXSelectedText`, keys in a text field as an edit of its text (`AXSelectedTextRange`, `AXLineForIndex`/`AXRangeForLine` for up and down), Command with a letter as the command with that shortcut in the app's menus (pressed through `AXPress`), Enter, Space and Escape elsewhere as `AXPress`, `AXConfirm`, `AXCancel`. A click at a place presses what is there, or gives a field the keyboard. Scrolling, Home, End and the pages are not done, and the model is told that they would need the whole Mac.
- **Command and Shift** are sent as keys of their own (`kVK_Command` 55, `kVK_Shift` 56) around the key: down with the flags growing, the key down and up with all of them, then up in the reverse order, the last event with no flags. The flags alone on the key's down and up left the system holding Command afterwards, so the person's next q would have been Command+Q, and the helper's own check refused to type (CD-031). All events are made before the first is sent, each with the program's mark. After them the system's keyboard state is read once more: a modifier that was sent here and still reads as held gets its key-up again with no flags. One that the person held before is never touched; the key is refused then. Clicks, scrolling and text are sent with no flags.
- **A letter's key** (Command with a letter, sent as an event) is looked up in the keyboard's layout with nothing held (`UCKeyTranslate`), not by asking a keyboard event what it writes: on the helper's working thread such an event writes nothing (CD-030). A keyboard without that letter, or one macOS does not tell, gets the key of a US keyboard.
- **Pictures** would need *Screen & System Audio Recording*. No call here belongs to it.
- **Whose permission?** [The trial](#the-trial) showed it on macOS 27.3: what Karya Code had, every program that it starts would have, a model's commands included. An app of its own keeps its own permission, and Karya Code gets nothing. So there is `Karya Computer.app` (`com.ks.code.computer`, no icon in the Dock). `mcp.toml` names the program inside it. Started like that, the program has no permission and needs none: it lets the system start the app (`open`) and passes lines over a socket in a folder that only this user can open. The app ends with it within about 0.1 seconds, also when it is killed.
- **Who talks to it?** Each end takes only the same signed program at the other one (`mac_door.rs`, the design that was reviewed for the browser helper). A socket only tells which process used it last, so a program could write and then become the genuine one. So each end names a Mach port of its own over the socket, and each sends its name to the other's port. The system writes down who sent a message, in that moment (audit token), and the signature behind that token has to have this program's own identifier and the certificate that this program was signed with; and it has to be the process that is at the other end of the socket, so that no third program passes on what the genuine one says. Without a certificate of its own nobody is believed; only a DEV build (feature `dev`) takes the identifier alone. But any program of the person can start the small program. So **the app asks the person itself**, once for each start, in its own window and before the first look: "May Karya read these apps, click and type in them until this answer ends?", with their names and ids. No answer within 100 seconds is no. Only a person's click is a yes: a click that ends on Allow within the last second and that the mouse or trackpad sent (the sender that the system writes into the event is 0), or the system's own Screen Sharing; a click that another program sent, or a press through accessibility, is not heard ([CD-028](issues.md)). Voice Control and Switch Control cannot say yes therefore; whether Screen Sharing's clicks have its sender is not proven **?**.
- **In that question** every app has a row of its own, with its name and whole id. More than 8 apps, or an id that does not fit, are refused instead of being cut off. Whether another window lies over the question is not looked at.
- **Who is an app?** Anybody can write an id into an app. So the grant also has its signature: a checksum of what the system calls its designated requirement, which names Apple or the maker's certificate and stays the same after an update. The running app has to fulfil it (`SecCodeCheckValidity`). Another signature, or a grant without one for an app that has one, is refused, and the person has to choose the app again. An app that nobody signed, or only ad hoc, has no such thing: its grant is for the id alone.
- **Outside of its app** the program can only look, never act, and only with what the one who started it has.
- **Self-signed builds:** the system keeps a grant for the bundle id together with the certificate. Our certificate stays the same, so grants outlive updates, as they do for the suite's other apps. A build signed ad hoc is a new program each time: the trial and DEV builds need the DEV certificate. Newer systems also ask from time to time whether an app may go on recording the screen **?**.
- **Apps:** the running programs of app bundles, by their files: bundle id, name of the `.app`, user. 91 took 23 ms the first time and 1.4 ms after that (M5 MacBook Air, release build, 2026-12-20).
- **Elements:** `AXUIElement`, with 1 second for each answer and 10 for a window, at most 60 deep; of a long list only the rows that can be seen. What an element is, is asked first, and its value only after that: never for `AXSecureTextField`, for a field whose label says password, or when the system does not say what kind of field it is. What is inside such a field is not read either. Of a value at most 4,000 signs are taken and 1,000 are shown. Chromium and Electron apps build their tree only when asked (`AXManualAccessibility`) **?**.
- **Clicks and keys:** `AXUIElementPerformAction` first, then `CGEvent`. Text as Unicode, so Hindi does not depend on the keyboard. A letter with Command is the key that writes it on this keyboard: where A is on one, Q is on another, and Command+Q ends the app.
- **Pictures:** ScreenCaptureKit with a filter for one window, so nothing that lies over it is in it. The old C call is no longer offered by the SDK.
- **The window with Stop** asks the system which windows are in front of it (`CGWindowListCopyWindowInfo`). It needs no permission for their places, and the program reads no titles **?**.
- **Esc twice:** a watch for keys in other apps, set up only where the system permits it already. While a password is typed the system gives its keys to nobody, so the button is needed as well.

## Windows

- **No permission is asked** by the system, so the grants, the question and the visible Stop are all there is.
- **Elements:** UI Automation. Secure fields have `IsPassword`; their value is never asked for, also when the system does not say whether it is one. What is in an element is asked before its value, also what the app marks as not worth reading, and with something in it there is no value. Store apps show as `ApplicationFrameHost.exe` and are refused, until the real program behind the window is looked up.
- **An app is the whole path of its `.exe`.** Some programs have their version in the path, as everything in `WindowsApps`, and have to be granted again after an update. Who signed it is not looked at: whoever can replace that file gets its grant.
- **Clicks and keys:** the patterns of UI Automation first (`Invoke`, `Toggle`, `SelectionItem`, `ExpandCollapse`), then `SendInput`, with Unicode for text. What the program sends has a mark in it, so that its own Esc is told from a real one. If Windows takes only a part of them, the keys that are still down are let go, for at most 0.1 seconds; if it takes those neither, a key can stay down.
- **Stop:** a window over all others that does not take the keyboard, on a thread of its own, in the scale of the screen that it is on. It counts as seen only if a click in the middle and near each corner of the button would meet it, and no visible window in front of it touches it. Esc comes from a low-level keyboard hook. Windows drops one that answers too late, and says nothing. So before each step a key that no keyboard has, with a mark, asks whether the hook still hears. If not, it is set up once more, and if that does not help the window says that only the button works.
- **UIPI:** a program cannot operate one with more rights, and `SendInput` does not say that it failed. So the other program's integrity is looked at first, and it is refused. `uiAccess` would lift this; it needs a trusted signature and is not wanted.
- **The secure desktop** (administrator questions, sign-in, lock screen) cannot be reached, which is right.
- **Pictures:** Windows.Graphics.Capture, one window alone, with the system's yellow border left on. Not DXGI duplication, which D71 names: it takes the whole screen, with every other app on it.

## Parts and size

| Part | |
|---|---|
| `desktop.rs` | what is needed of a system (`Desktop`). It finds and does, and decides nothing. A step that a system does not have yet refuses |
| `policy.rs` | grants, the apps that are never operated, secret fields |
| `server.rs`, `tools.rs` | protocol, tools, and the order of all checks |
| `walk.rs` | the walk through a window's elements, when a value is asked for, and what a key or click really meets, for both systems |
| `rows.rs` | which of several with the same label |
| `keys.rs` | which keys are still down |
| `panel.rs` | the words of the window with Stop, whether it is covered, its screen, the rows of the question, and Esc twice |
| `mac.rs`, `win.rs` | looking, clicks and keys |
| `mac_panel.rs`, `win_panel.rs` | the window with Stop, on the Mac also the question |
| `mac_app.rs`, `mac_door.rs`, `mac_peer.rs` | the app of its own, who is at the other end (Mach messages with the sender's audit token), and who signed an app |
| `picture.rs`, `text.rs`, `journal.rs` | covering and shrinking, quoting and base64, the log |

The program has 0.5 MB (Mac, release build, 2026-12-20). Expected with both, not measured: under 1.5 MB for each system, its own download beside the app's, with a checksum and the app's signed way of updating. Removing it takes the program, its entry in `mcp.toml` and its log; the grants in the system's settings only the person can remove.

**MCP:** 2025-11-25 and back to 2024-11-05, over input and output. A message has at most 1 MB.

**Hooks in Karya Code, not built:** its own client shows a model by API only the words of a result, "[image is not shown]" instead of a picture. Until that changes, such a model has `read_window` only. The question could show `click` with the app and label first instead of as JSON.

## Dependencies

Used: `serde`, `serde_json`, and since 2026-12-20, with the owner's yes, `windows` on Windows and `objc2`, `block2`, `objc2-app-kit`, `objc2-foundation` on the Mac, all in the versions that were in `Cargo.lock` already. Not added: what is only for pictures. The table is what the decision was made from, read from `Cargo.lock` and from the packages on this computer on 2026-12-20. "In the lock" means for the app's window, so nothing new to download; it still counts as new here.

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

1. **Done:** protocol, tools, rules, a made-up desktop, tests.
2. **Done:** [the trial](#the-trial).
3. **Done:** Windows, all but pictures.
4. **Built, not proven:** the Mac, all but pictures.
5. **Done:** settings page and packaging. A release for Windows waits for the owner.
6. [The Mac's open points](#before-a-release-for-the-mac), then its release.
7. Pictures on both.

## Before a release for the Mac

Each needs the person, who alone can give the permission. First with a DEV build signed with the suite's certificate (`scripts/mac/make-computer-app.sh`), one chosen app with Ask First, and a small window of our own as that app:

1. Can it read, press, click and type with the limited choice at all? Calls that ask the system instead of one app (what lies at a place, where the keyboard is) may be refused then. The program does nothing in that case, so it would be safe but of no use.
2. When does the system ask with Ask First, for how long does a yes count, and what does a request answer meanwhile?
3. Do keys and the mouse arrive, and does Esc twice?
4. Is the window with Stop seen over an app in full screen and on a second screen, and is another window over it noticed? Does something of the system always lie over it, so that nothing would work?
5. Does the grant outlive an update, of Karya Computer and of the chosen app?
6. Are all apps readable in the question, with one and with eight?

If 1 or 3 fails with chosen apps, the Mac part is not released: the only other way would be Bypass System Protections, and a model's helper should not have that.

## The trial

Which app does macOS give the permission to: Karya Code, which starts the program, or the program? `scripts/mac/trial-permission.sh` made three things, signed ad hoc: **Parent**, which stood for Karya Code; a plain program that Parent started as Karya Code starts a server; and **Computer**, an app of its own that macOS started. Each only looked whether it has the permission. The owner gave it by hand on macOS 27.3 on 2026-12-20:

| On the list | Parent | plain program | Computer |
|---|---|---|---|
| nothing | no | no | no |
| only Computer | no | no | **yes** |
| Computer and Parent | yes | **yes** | (was on the list) |

So `karya-computer` is an app of its own on the Mac, and Karya Code is never put on that list.

To do it again: `prepare`, then System Settings, Privacy & Security, **System & App Protection Override** (before 27.3: Device Control and Data Access, or Accessibility), choose the app from the list, then **one** harmless app with Ask First, not Bypass System Protections; `check` after each change; at the end take both off the list and `remove`. An ad hoc signature is a new program after each `prepare`.

## What the app has to do

Built on 2026-12-20 as the shared page [Extensions](extensions.md). On the Mac it is about `Karya Computer.app`. `<data>` is the app's data folder, where `mcp.toml` is, and `<place>` is `<data>/extensions/karya-computer`. The page stands under Extensions in Settings. It keeps no state of its own: *installed* is that the program is in `<place>`, *on* is `enabled` of its entry.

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
- The person picks an app. The page shows its name and under it only the id; the whole entry that `--look-at` gave as `app` goes into `mcp.toml`, as `"--target-app", "<that>"` in `args`; taking it away removes both. An app that the program never operates cannot be picked. `--look-at` answers this.
- "May click and type" adds or removes `--allow-actions`. Off at first.

**Turn on** (switch)
1. Only with at least one app. The text beside it says that a model reads what is in these apps, and that it goes to the model's provider.
2. `mcp::switched`, as for every server. It counts from the next answer on.
3. On the Mac, when the program says that the permission is missing: `--permission` says so, with the granted apps. The page then has a button that opens the system's settings (`x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility`, which opens System & App Protection Override on 27.3), and these words beside it: *Choose Karya Computer, then only the apps you chose here, each with Ask First. Do not choose Bypass System Protections: with it Karya Computer could control your whole Mac and reach all your data. In the apps you choose it can read and change everything you can.* Karya Code itself is never to be added there, and the page says so. The system shows in the menu bar when it controls an app.

**Turn off** (switch): `mcp::switched`. An answer that is running keeps the program until it ends, so the page offers to stop it.

**Uninstall** (button)
1. Stop the answers that use it, and turn it off.
2. Take the entry out of `mcp.toml`, if it is ours. If the person changed the file so that this is not clear, leave it and say which lines.
3. Delete `<place>`, after looking that it is a real folder in `<data>/extensions` and no link, and the two log files.
4. The permission in the system's settings stays in its list and has no effect without the program. Say so, with the button to the settings. The app does not change that list itself.

**Update:** with the app, in the same way as Install; entry, apps and switch stay. Never while an answer uses it.

## Tests

- **Without a computer** (`cargo test -p ks-code-computer`): the rules above on a made-up desktop in which elements change, also while the window with Stop comes, rows change places, a field comes after the reading, windows lie over others, the keyboard goes elsewhere and Stop comes in the middle; the protocol with nonsense in it; and the real program over its input and output.
- **On the Mac, without the permission:** reading texts, lists, places and errors of the system; the bundle id of a real app and of a made-up browser; the signature of Apple's apps, also of a running program; the running apps; the walk through a window with elements that go away, do not answer or contain themselves; which key writes a letter, without sending one; the lines between the small program and the app and its end; who is at the other end, by a Mach message: the genuine program is believed, another program, one that said it and then became the genuine one (`exec`, or started it before or after), and the genuine one whose word another process at the socket passes on are refused. By hand on 2026-12-20 with a DEV app: `--permission`, a whole session that is told the permission is missing, and the app gone 0.1 seconds after its client ended or was killed. The first answer came after 0.3 seconds.
- **On the Windows test laptop** (`examples/try_windows.rs`, 2026-12-20, Windows 11): the real program against a window of the test's own, with a second window that was not granted. Proven: reading with Hindi; the secure field in no answer and refused for typing, click and keys; press, click, keys, Hindi and emoji, scroll; a window over the place; Stop put to the front again; its own Esc not counted; Esc twice and the button stop the typing and everything after; no text in the log. Also that nothing is done while a window that lets clicks through lies over Stop and comes back again and again; that a password field which came into a text after the reading gets no key; and that a text with a secure field in it has no value. After Esc twice the last sign came 5 to 23 ms later, after the button 35 to 55 ms, with 105 to 135 of 2,000 signs typed. Reading that window took 0.2 to 0.4 seconds. The screen had a scale of 125 %; the same was done in a window that knows nothing of scales and is stretched by Windows. A granted app of the test's own with administrator rights was refused for reading, typing and clicking, and the program itself does not start with such rights.
- **Again on 2026-12-21** on the same laptop, with the program of this branch: all of the above passed, also Stop covered by a window that comes back five times; the helper's own tests there 58 of 58. After Esc twice and after the button the last sign came 27 and 35 ms later, with 120 of 2,000 signs typed; reading took 0.18 seconds. An earlier run that morning was refused throughout, rightly: a system message about the battery lay over the whole screen, so Stop could not be seen.
- **Not proven on Windows:** that keys are let go when Windows takes only a part of them, and that a hook which Windows dropped is set up again, as no test can make Windows do either; rows with the same button; several screens, also with different scales; real apps; a real model; and a real finger on Esc, as the test sent the keys itself.
- **Not proven on the Mac:** every call that reads or operates another app, the question and the window with Stop. [What to try](#before-a-release-for-the-mac).

## What a review found

On 2026-12-20 somebody who had not written this read the code and found eight faults. Some claims here were wrong until then: that a secure field is never read (a document around it gave its text), that an element is still the same (nobody looked again after the window with Stop, and two with one name were not told apart), and that Stop can be seen (one point of it was looked at).

| Found | Now | Not closed |
|---|---|---|
| A document's value had the secret of a field in it | no value for what holds others | an app that does not say that a secure field is in a text |
| A new password field passed for what is around it | each step from what is really there is looked at; typing needs the very element | |
| Pressed without a look after the window with Stop | looked at again | some milliseconds |
| Two with the same name | the element itself is compared; `which` and `where` in the question | texts that the app does not tell accessibility |
| Labels and apps that were not known | many more, also in other languages | no list is complete |
| Apps cut off in the Mac's question | a row for each, at most 8 | never seen on a real Mac screen |
| Stop covered, or on another screen | every window over it counts; the app's screen | what covers it between two looks; with windows on two screens it is on one |
| Keys that stay down, a hook that is gone, an id that another app took | let go; asked before each step; signature on the Mac | if Windows refuses the release too; apps that are not signed; Windows paths |

A second look found three more, which are closed too: the number stood behind the app's text and could be cut off or imitated; a named group or picture that came into an element was clicked under the old name; and a place in a picture was still used after another window was read, without a look at the password fields.

A helper that any program of the person starts from a command line is a matter of the app's shell tool, not of this program.

## What is our own

All code and texts here were written for this. FreeFall (`walidboulanouar/freefall`, MIT) is named in D71 as a reference for the architecture. For this spec and code its repository was **not opened, downloaded or copied**: what is shared is the idea in D71, accessibility first and pictures second. The calls of the systems are those of their makers' documentation.

## Questions for the owner

Open are the first two. The others were decided as recommended on 2026-12-20.

| Question | Recommendation |
|---|---|
| Release the Mac part? | not now, and Windows neither. The Mac when [its points](#before-a-release-for-the-mac) are proven with chosen apps |
| `objc2-screen-capture-kit`, a new download? | not now. Decide with the pictures, after its version and licence are checked |
| Code editors, Finder and Explorer are refused too, beyond what was asked for, because each can start any command | keep |
| Ask also before looking? A task of ten steps asks about twenty times | yes for the first release, as for every server; look at it again after real use |
| Pictures through Windows.Graphics.Capture instead of D71's DXGI? | yes; one window instead of the whole screen |
| A download of its own, or in the installers but off? | of its own: D71 wants 0 KB in the app, and on the Mac it needs its own bundle anyway |

## Sources for the Mac's permission

Read on 2026-12-20: the header `AXUIElement.h` of SDK 27.3; Apple's [news for developers](https://developer.apple.com/news/?id=oqng0zjk) and [support page](https://support.apple.com/en-us/149699); answers of Apple's developer support [on who can have the entitlement](https://developer.apple.com/forums/thread/858570) and [on known apps](https://developer.apple.com/forums/thread/862005); the [notes for companies](https://support.apple.com/en-us/148830). The entitlement's name and rules are not published, and the release notes of 27.3 could not be read (the page came without its text).
