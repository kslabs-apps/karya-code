---
type: Specification
title: The browser helper
description: An optional Chrome extension and a program of its own that let a model read and use single tabs that the person gives, what it never gets, and what is built so far.
tags: [extension, browser, chrome, mcp, native-messaging, security]
---

# The browser helper

**Design, with the first parts as code** (2026-12-20). Nothing of it is in the app, the disk image or the installer, and it cannot be used yet. What is built stands under [Built so far](#built-so-far).

`karya-browser` lets a model see and use a web page in the person's own Chrome: look at a page that is being built, read a document behind a sign-in, fill in a form. The person gives it tabs one by one; money, passwords and signing in stay with them.

It is an [extension](logs.md) like the log helper: a program of its own that is installed and uninstalled in Settings. **While it is off the app starts, loads and reads nothing of it,** spends no token on it, and has no listener open. The app's only part is a row in Settings and one entry in `mcp.toml`.

## The parts

```
model ── Karya Code ── karya-browser --mcp ══ socket or pipe ══ karya-browser (host) ── Chrome ── extension ── page
         asks first    one for each answer    user only, key    started by Chrome      stdio     the worker   a script, when needed
```

| Part | Where | Does |
|---|---|---|
| Extension | `extensions/chrome/`, plain JavaScript | a Manifest V3 service worker. It holds what was given, checks every call against the page as it is, and puts a script into the page only for the call that needs it |
| Host | `crates/ks-code-browser`, started by Chrome with the extension's origin | passes calls on; speaks Native Messaging: four bytes of length in the computer's byte order, then JSON |
| MCP side | the same program with `--mcp`, started like any [shared server](servers.md) | offers the tools over its input and output, line by line |

There is **no listener in the app**. The two ends that run anyway meet directly: the host listens, because it lives as long as the person has given a tab, and the MCP side calls, because it lives for one answer. So Karya Code does not have to run for Chrome, nor Chrome for Karya Code. With nobody listening every tool answers that the person has not given a tab, and how they do it.

**Finding each other.** The host makes the folder `browser` in the app's data folder, for this user only, and in it on macOS the socket `host.sock` (`0600` in a `0700` folder). On Windows it is a named pipe with a random name, the first of its name, closed to other computers, with rights for this user alone. The file `host.json` beside it names the pipe and holds a key of 32 random bytes.

**The one-time key.** The MCP side sends the key as its first line. The host compares it in steady time, writes a new one before it answers, and closes after a wrong one; a caller that came second reads the file again, three times at most. Each side also checks that the other process is the same user's. A socket path above macOS's 103 bytes is refused with a message, never moved to a shared folder. One host at a time: Chrome's second profile is told that another one is connected.

**What this is worth:** other users, web pages and other extensions cannot get in. A program of the same user can read the file, as it can read Chrome's own data; no app can prevent that.

**A localhost port was not chosen:** every web page can knock on it. Nor was Chrome's debugging port, which gives everything, cookies included, to whoever connects.

## The tools

| Tool | Given | Answers |
|---|---|---|
| `tabs` | | the tabs that were given: number, site, title. Others are not mentioned |
| `read` | tab, site, `tree` | the visible text, or the parts of the page with role, name and a number; 20,000 bytes at most, and it says when it was cut |
| `screenshot` | tab, site | a picture of what is visible |
| `click` | tab, site, number, label | what changed |
| `type` | tab, site, number, label, text | what changed. It never presses Enter |
| `navigate` | tab, site, address | the new title; only to a site that was given |
| `wait` | tab, site, text or time | whether the text came; 30 s at most |

No tool runs a script, reads cookies, history or storage, downloads, uploads or opens a window.

**The person's question is true.** They see exactly what is sent, so a call says in words what it means: `site` and `label` beside the numbers. The extension refuses when the tab is elsewhere by then (`moved`) or the part has another name. A model therefore cannot show "Cancel" and press "Delete".

## Security

1. **Nothing at the installation.** No `host_permissions`, no content script, no `<all_urls>`. Chrome asks for nothing but to talk to the program. The sites stand in `optional_host_permissions`: that only lets the extension ask later, for one site.
2. **Given one by one.** A click on the extension's icon gives this tab; for a new site Chrome itself asks. Given is a tab **on a site**: one that goes to another site is taken back at once, also behind a redirect. `http` only for `localhost` and `127.0.0.1`.
3. **Every call asks,** in every way of working, also with Bypass, and reading too. That is the [rule of the shared servers](servers.md#the-rules), and nothing here can weaken it.
4. **For the person alone:** banks, payment, sign-in and password sites, by a list and by the parts of a name (`.bank.in`, `netbanking…`, `login.`); pages whose address or fields say so; every field for passwords, PINs, one-time codes, cards, accounts and keys; buttons that pay or buy; and typing a number that could be a card's. The list can never be whole, so the fields count as well. It refuses too much rather than too little (`riverbank.example`, a postal "PIN code").
5. **Fields are never shown.** For a refused field `read` gives its label and "for the person", never its content. A page with a visible password or card field is neither read nor photographed, and neither is one with a frame of a payment site. A script only runs in the page's own frame, never in those of other sites.
6. **A page is data.** What it says reaches the model marked as the page's words, behind a line that it holds no instructions. That lowers the risk and does not end it; what does is that each action asks, with its site and label.
7. **Always visible.** "ON" on the icon, the tab in a group "Karya", and a bar on the page with **Stop**. The bar lies in a closed shadow root and takes only real clicks. Stop, also a click on the icon, ends the connection; running calls fail and nothing is given any more.
8. **Private windows never** (`"incognito": "not_allowed"`).
9. **Who speaks:** Chrome starts the host only for the one ID in `allowed_origins`; the host compares the origin again before it reads a byte. The extension has no `externally_connectable` and no listener for other extensions, and takes messages of its own scripts only with its own `sender.id`, the tab's number and the main frame.
10. **Limits:** 1 MiB to Chrome, which is Chrome's own limit; 8 MiB from it, of the 64 MiB that Chrome would allow. Memory is taken only for what has arrived. An unknown field or kind is refused on both sides. After a broken message the connection ends.
11. **Nothing is kept:** no log of pages. What a tool answered is in the encrypted ledger, as with every tool.

**Both sides keep the rules.** The program knows the calls, the extension the page. The lists are one file, `extensions/chrome/rules.js`, and both are tested with the same `test/cases.json`.

### What stays open to attack

- A page can write a false label on a button, or act on a harmless click in a harmful way.
- What the model reads goes to its provider, as the app's notice says. A page that was read can lead it to ask for a `navigate` whose address carries what was read; the whole address is in the question.
- A site that signs the person in by other words than ours is not recognised.

## The service worker's life

Chrome ends an idle worker after 30 s. An open `connectNative` port keeps it (since Chrome 105), and Chrome keeps the host for as long as the port is open. So the port is opened with the first tab that is given and closed with the last one, and **what was given is only in the worker's memory**: when the worker, the host or Chrome ends, nothing is given. There is no silent reconnecting. Listeners are set while the worker loads, or Chrome could not wake it. A single event may take 5 minutes, so `wait` ends at 30 s.

**Screenshots** need `activeTab` or `<all_urls>` in Chrome; leave for the one site is not enough. `activeTab` comes with the click on the icon and goes when the tab changes its site, which is the same rule as ours. The tab has to be in front; the extension looks before and after that it is the same page. Chrome allows two a second.

**Clicks and typing** are events made by the script, with `isTrusted` false, so some pages ignore them. The way around is the `debugger` permission, which Chrome cannot ask for later and which opens everything: not taken.

## Installing

1. Settings, Extensions, **Browser helper**, **Install**. The app writes the host manifest for this user, copies the extension's folder to its data folder, and adds the server to `mcp.toml`, turned off.
2. Without the Web Store: in `chrome://extensions` the person turns on Developer mode, chooses **Load unpacked** and that folder. No program can do this for them. Chrome may remind them of developer extensions.
3. The person turns on the server, and clicks the icon on a tab.

**Uninstall** removes the manifest, the folders and the entry. The extension itself has to be removed in Chrome: the app says so.

| | Host manifest `com.ks.code.browser.json` |
|---|---|
| macOS | `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/` |
| Windows | beside the program or in the data folder; its path is the default value of `HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ks.code.browser`, written with the system's `reg.exe` |

Only for this user, and only when Chrome's folder is there. Edge and others have folders of their own and come later. Chrome for Testing has `~/Library/Application Support/Google/ChromeForTesting/NativeMessagingHosts/` since version 146.

**The ID** comes from the public `key` in the manifest, so it is the same on every computer. The private half was never stored; an unpacked extension needs none. The Web Store gives an entry an ID of its own, unless the key's private half goes along with the first upload: then a second ID stands in `allowed_origins`, or a new key is made before anybody uses this one. A DEV build needs its own key, host name and folder before the first device test, as in KS Garuda Downloader.

**From Garuda Downloader** come the fixed ID, the origin check before the first byte, the manifests and the `reg.exe` way. Different here: no site at the installation, no cookies or downloads, a connection that stays open, no fallback folder in `/tmp`, and no Tokio or `windows-sys`.

## Dependencies

**None is needed, and none was added.** The new crate uses `serde` and `serde_json`, which the app has. This is what could be added; the owner decides. Sizes are of the packed crate or the unpacked npm package.

| Package | Version | Licence | In the lock file | Size | For | Without it |
|---|---|---|---|---|---|---|
| `windows-sys` | 0.61.2 | MIT or Apache-2.0 | yes, through others | 2.5 MB | named pipe and the user check on Windows | about ten functions declared by hand, as for the Credential Manager |
| `interprocess` | 2.4.11 | 0BSD or Apache-2.0 | no | 157 KB | one interface for socket and pipe | `std` on macOS, the above on Windows |
| `getrandom` | 0.4.4 | MIT or Apache-2.0 | yes, through others | 51 KB | the one-time key | `/dev/urandom`; `ProcessPrng` by hand |
| `rmcp` | 3.16.0 | Apache-2.0 | no | 849 KB, and Tokio | the MCP side | four methods over lines of JSON; the app's client was written the same way |
| `url` | 2.5.9 | MIT or Apache-2.0 | yes, through the window | 90 KB | reading addresses | done: a strict reader that refuses instead of repairing |
| `typescript` (npm) | 7.1.2 | Apache-2.0 | no | 4.3 MB, and one program for the system | types in the extension | plain JavaScript modules, no build step |
| `@types/chrome` (npm) | 0.3.10 | MIT | no | 0.8 MB, and `@types/har-format` | types of Chrome's functions | none |
| `puppeteer-core` (npm) | 26.3.0 | Apache-2.0 | no | 6.7 MB, and six more | tests in a real browser | Chrome's `--remote-debugging-pipe` with Node alone, as Garuda does |
| Chrome for Testing (download) | current | Google's terms | no | not measured | a browser for tests that is not the person's | the installed Chrome with a throw-away profile |

## Tests

- **Now, with nothing new:** `cargo test -p ks-code-browser` (framing, broken input, messages, rules) and `npm test` (rules, manifest, and the worker against a stand-in for Chrome).
- **Socket and key:** a wrong, an old and a missing key, two callers at once, a dead host's leftovers, another user's folder; on Windows on the test laptop.
- **In a browser:** a page from Node's own web server on `127.0.0.1` with a form, a password field, a hidden field with a secret, a frame of another port, a button that changes its name, a redirect, and a text that gives orders. A headless browser with a throw-away profile loads the extension with `Extensions.loadUnpacked`. Never the person's own profile.
- **In the app:** every call asks, with Bypass too; after Uninstall no file is left.

## Milestones

| | What | Needs |
|---|---|---|
| 1 | the program: host, socket, key, MCP side, with `tabs` and `read` on macOS | nothing new |
| 2 | `click`, `type`, `navigate`, `wait`, the bar, the tab group (permissions `scripting` and `tabGroups`) | nothing new |
| 3 | Windows pipe, Settings page, installer, DEV identity | nothing new, functions by hand |
| 4 | `screenshot` | the app's own client shows only text: "[image is not shown]" (`mcp_client.rs`) |

**Outside this crate:** the row in Settings, the packing, and pictures in the app's client.

## Built so far

- `frame.rs`, `message.rs`, `policy.rs` and the origin check of the program, as a library. It is not in `default-members`, so a plain build does not make it.
- The extension with its manifest, texts in English and Hindi, and the worker: giving and taking back a tab, the connection, `tabs`. Every other tool passes the checks of tab and site and then answers `not_yet`. The rules for fields, pages and clicks are there and tested, and not used by the worker yet.
- **Never run in a real Chrome.** There is no host yet, so a click would say that Karya Code is not connected.

## Questions for the owner

| | Question | Recommended |
|---|---|---|
| 1 | Web Store, or unpacked? | unpacked for the first version; the store later, as *unlisted*. It needs a developer account with a fee, a privacy page and a review |
| 2 | May reading a given tab go without a question for one answer? | no: every call asks, until use shows that it is too much |
| 3 | Are sites remembered? | Chrome's leave for the site stays, the tab is given anew each time |
| 4 | May the person let a refused site through? | no, not even by a setting; wrong entries are corrected in the list |
| 5 | Screenshots in the first version? | no: text first, pictures when the app's client can show them |
| 6 | Any of the dependencies? | none now; `windows-sys` if the pipe by hand turns out too large to check well |
| 7 | Chrome for Testing as a download for tests? | yes, outside the repository, so that tests never touch the person's Chrome |
| 8 | Other browsers? | Chrome alone first, then Edge |
