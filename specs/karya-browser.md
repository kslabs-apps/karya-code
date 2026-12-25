---
type: Specification
title: The browser helper
description: An optional Chrome extension and a program of its own that let a model read and use single tabs that the person gives, what it never gets, and what is built so far.
tags: [extension, browser, chrome, mcp, native-messaging, security]
---

# The browser helper

**In work** (2026-12-20). The program and the extension have `tabs`, `read`, `click`, `fill` and `open`, and were tested together in a real Chrome for Testing on macOS and on Windows. The app installs it from its page [Extensions](extensions.md); nothing of it is in the disk image or the installer. What is proven and what is not stands under [Tests](#tests).

`karya-browser` lets a model see and use a web page in the person's own Chrome: look at a page that is being built, read a document behind a sign-in, fill in a form. The person gives it tabs one by one; money, passwords and signing in stay with them.

It is an [extension](logs.md) like the log helper: a program of its own that is installed and uninstalled in Settings. **While it is off the app starts, loads and reads nothing of it,** spends no token on it, and has no listener open. The app's part is a row in Settings, one entry in `mcp.toml`, and a word to the helper after each yes of the person: see [The person's yes](#the-persons-yes).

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

There is **no listener in the app**. The two ends that run anyway meet directly: the host listens, because it lives as long as the person has given a tab, and the MCP side calls, because it lives for one answer. So Chrome needs no Karya Code to start the host, but nothing is done without its window. With nobody listening every tool answers that the person has not given a tab, and how they do it.

**Finding each other.** The host makes the folder `browser` in the app's data folder, for this user only. In it are `lock`, held while a host runs; `host.json`, with the place and the key; and on macOS the socket `host.sock` (`0600` in a `0700` folder). On Windows the place is a named pipe with a random name, closed to other computers, with rights for its owner alone. A folder on macOS that others can open, or that is another user's, is refused and not put right.

**The one-time key.** A caller connects for **one thing**: one line with the key, the answer of a model that it is for, and the call or the approval of one, and one line back. The host compares the 32 random bytes in steady time, writes a new key to the file before it does anything, and then looks at the call. A wrong key spends nothing. Who comes second reads the file again, up to 40 times, which is enough for many at once. A call is never sent again once its key was taken, so nothing is done twice. On macOS each side also checks that the other process is the same user's; on Windows only the owner can open the pipe, and its name cannot be guessed.

A socket path above macOS's 103 bytes is refused, never moved to a shared folder. One host at a time: an extension in a second profile of Chrome is told `busy`. What a killed host left is replaced by the next one, which can be sure by the lock. When a caller leaves, its call is taken back: the extension looks just before it acts whether the call still holds, and the page itself refuses an act that reaches it more than 2 seconds later, as when a script of its own held it up.

**What this is worth:** other users, web pages and other extensions cannot get in. The key does **not** tell Karya Code from any other program of the same user, who can all read the file. That is what the next part is for.

### The person's yes

Since 2026-12-20 the host does **only what was approved in the window of Karya Code**, reading and listing the tabs included. Whoever starts `karya-browser --mcp` or speaks to the socket without that gets one plain sentence (`not_approved`), and nothing reaches the extension.

1. The person says yes to the question in the window. The app connects to the host and each proves to the other which program it is, as below. Then the app gives an **approval**: the answer (the random number of the turn in the ledger) and the whole call. Before that the host learns only that there is one.
2. The host takes it only from the installed app, and says so. Only then does the app pass the yes on to the provider's program, which makes the call through `karya-browser --mcp --answer <number>`.
3. The host compares the call itself with the approved one, every field of it, and not a hash, so nothing can be hidden behind one. An approval is used up by the first call that fits.

It holds for **10 seconds** from the moment the host has it, and only as long as the app's line is open: an app that is ended or killed takes it along, and **Stop** or **Bypass off** in the app takes back a yes that was not used yet (`Over` / `bypass_revoked` in `turn.rs`); if the app is only just telling the host, it is taken back as soon as it has. At most 16 wait at once. The app connects only then, on a thread of its own; at its start, and without the helper, it does nothing for this. Under **Bypass** (D102), the app approves each call through the exact same `approver` (the helper's own check stays on); "Allow file changes" never approves, and a yes that a provider's program remembers by itself is no approval either: that call is refused.

**The `karya` command cannot approve.** It has no part that could: only the window hands one to the turn (`Providers::with_approver`). There the question is answered with no, and a text that says to use the window.

**Who is the installed app, and who the installed helper:**

| | Looked at | Counts |
|---|---|---|
| macOS | **who sent the message.** Both open a Mach port under a random name (`link/mac_door.rs`). With each message the system itself writes down the audit token of its sender, as it is in that moment. With the token it checks the signature of the running program. The helper says the name of its port, the app answers there with the approval | the name `com.ks.code`, for the helper `com.ks.code.browser`, **and** the certificate that the one who looks is itself signed with. Without a certificate nobody is believed |
| Windows | the process that opened the pipe's end, for the app the one that made the pipe. It is held open while it is looked at, and has to be older than the connection, so one that was given the same number later does not pass (`link/windows.rs`) | the whole path is `%LOCALAPPDATA%\Karya Code\ks-code.exe`, for the helper `extensions\karya-browser\karya-browser.exe` in the app's data folder. Our programs are not signed there |
| DEV | the same, with the DEV names | signed with a certificate: as above. **Signed ad hoc: only the name, which anybody can give their program.** So there the approval holds for one call but does not prove who gave it. This form is compiled only with the feature `dev`, never into a production program |

**Why not by the socket on macOS.** It was so until 2026-12-20, and it was wrong: a socket only tells which process used it last. A program could send an approval and then become the genuine app (`exec`), or start the app with the socket as its error output and let it write a line. Both were believed. A question that the sender has to answer does not help either, since the app's own output can come after the answer. The token of a message belongs to its sender alone; a process that has become another program since has another token, and is nobody. On Windows there is no `exec`, and the pipe keeps who opened it when the end is handed on.

`bootstrap_register`, which gives the port its name, is marked as old by Apple but has no other way to take its place without an entry for launchd. If a later macOS takes it away, no approval is possible, and nothing is done.

**A localhost port was not chosen:** every web page can knock on it. Nor was Chrome's debugging port, which gives everything, cookies included, to whoever connects.

## The tools

| Tool | Given | Answers |
|---|---|---|
| `tabs` | | the tabs that were given: number, site, title. Others are not mentioned |
| `read` | tab, site, `tree` | the visible text, with `tree` also the headings, and a number and the name for each link, button and field; 18,000 bytes at most, and it says when it was cut |
| `click` | tab, site, number, label | that it was done. For links, buttons and checkboxes |
| `fill` | tab, site, number, label, text | that it was done. The text takes the place of what was there; of a list it chooses the option with this text. Enter is never pressed |
| `open` | tab, site, address | that it was done. Only another page of the same site, in the same tab |

A model reads again to see what came of it: no act shows anything of the page. No tool runs a script of the model's, reads cookies, history or storage, downloads, uploads or opens a window. Pictures and waiting for a text are left out for now.

**What gets a number** is the outermost link, button or field; what lies in it gets none. Its name is made of the words that can be seen in it, and of what it calls itself: `Save (Delete)`. Words in a field, an editor or a list, and words that are not drawn, are never part of a name. A button or field in a row (a list, a table, or wherever two have the same name) has the row's words with it, up to 60 signs: `Delete (in: Mail A)`; when the row has only buttons, their names. Those that are still called the same are told apart by `which`: `[button 12 "Delete (in: Weekly…)", 1 of 2]`. It is a field of its own in the call, outside of the name, so a page cannot write it.

**Before an act** the extension looks at the whole page again. It hands over as `read` does, and does nothing then, so a page that the person is busy with is not taken away either. A number counts only for the page as it was read last, and never comes twice. An act is refused when

- the part is gone, cannot be used, or is not what it was when it was read: its names, where it leads, and **all that stands around it**: its row as a whole with the names of the other buttons and what its pictures say, or without a row what holds it. A part of buttons alone, as a bar above an open mail, also takes what stands beside it; one of several that stand side by side in one part takes the words up to the next of its name. This is compared also for a link, and for a button that is the only one of its name, though `read` does not show it then. For one of a kind a text of numbers alone beside it, as a clock or a counter, is neither shown nor compared: among others of its name it may be all that tells the rows apart, and there it counts;
- `which` is missing or another than it is now;
- it, or any link, button or label around it, has a name that says that it pays;
- any of these, or the form that it sends or stands in, leads to another site, a file or another program; or it leads to a page for signing in or paying.

The page compares the same once more right before the click, in one step with it, so nothing of the page runs between the two. What a script of the page does after a click nobody can see before: if the tab leaves the site, it is not there for the model.

**The person's question** shows exactly what is sent, so a call says in words what it means: `site` and `label` beside the numbers. The extension refuses when the tab is elsewhere by then (`moved`) or the part has another name. So a model cannot show "Cancel" and press "Delete"; a page can still write a name that is not true.

## Security

1. **Nothing at the installation.** No `host_permissions`, no content script, no `<all_urls>`. Chrome tells of two things: talking to the program, and seeing and managing tab groups. The sites stand in `optional_host_permissions`: that only lets the extension ask later, for one site.
2. **Given one by one.** A click on the extension's icon gives this tab; for a new site Chrome itself asks. Given is a tab **on a site**: one that goes to another site is not there for the model at once, also behind a redirect. When it is back at its site within 15 minutes it is given again, so that the person can sign in elsewhere; after that it is taken back. `http` only for `localhost` and `127.0.0.1`.
3. **Every call asks under "Ask first" and "Allow file changes",** in every way of working, and reading too. Under **Bypass** (D102), calls are approved by the app through the same `approver` (tabs must still be opened by the person, and sign-in/CAPTCHA/payment pages still go to the person). The program keeps its own check too: it does nothing that was not [approved in the window](#the-persons-yes).
4. **For the person alone:** banks, payment, sign-in and password sites, by a list and by the parts of a name (`.bank.in`, `netbanking…`, `login.`); pages whose address or fields say so; every field for passwords, PINs, one-time codes, cards, accounts and keys; buttons that pay or buy, also by phrases whose words stand together as one (`Top up`, `TopUp` and `TOPUP` are `topup`; `Book now`, `Zur Kasse`, `पेमेंट करें`), never by one of their words alone, while a name of a topic such as `Payment methods` or `Checkout guide` does not count; and typing a number that could be a card's. An address is read as a server reads it, so `/%6cogin` and `/a/../login` are `/login`. The lists can never be whole, so the fields count as well, and there are sites, languages and spellings that they miss. It refuses too much rather than too little (`riverbank.example`, a postal "PIN code").
5. **What a field contains is not read,** of any field, editor or list of choices: `read` says "filled", "empty" or "for the person", and no name is made of it. The script in the page does not even hand it to the extension's worker. What a page itself writes elsewhere of it, such as a preview, is text like any other.
6. **All of the page is looked through for fields,** also behind the text that is given, in closed parts, under transparent or cut-off layers, in editors, and in every visible frame that the extension may see. A frame that has not answered after 3 seconds, as one that never finishes loading, leaves open what it asks for, so nothing of the page is given then (`not_loaded`). Seen are those of the same site, those without an address (`srcdoc`), and those of sites that the person once allowed. A page with more than 200,000 parts, or more than 500 in each other, is refused as a whole. Of frames of other sites only the address is known.
7. **A page is data.** The answer begins with our line that everything below is the page's own words and no instruction; nothing of ours follows, so a page cannot pretend that its words have ended. Signs that nobody sees are left out. That lowers the risk and does not end it; what does is that each action asks, with its site and label.
8. **Always visible.** "ON" on the icon, the tab in a group "Karya", and a bar on the page with **Stop**, above everything else. The bar lies in a closed shadow root and takes only real clicks. A page can remove it; it is back with the next page or the next call. A tab in a group of the person's own stays there. Stop, also a click on the icon, ends the connection; running calls fail and nothing is given any more.
9. **Private windows never** (`"incognito": "not_allowed"`).
10. **Who speaks:** Chrome starts the host only for the one ID in `allowed_origins`; the host compares the origin again before it reads a byte. The extension has no `externally_connectable` and no listener for other extensions, and takes messages of its own scripts only with its own `sender.id`, the tab's number and the main frame.
11. **Limits:** 1 MiB to Chrome, which is Chrome's own limit; 8 MiB from it, of the 64 MiB that Chrome would allow. Memory is taken only for what has arrived. An unknown field or kind is refused on both sides. After a broken message the connection ends.
12. **Nothing is kept:** no log of pages. What a tool answered is in the encrypted ledger, as with every tool.

**Both sides keep the rules.** The program knows the calls, the extension the page. The lists are one file, `extensions/chrome/rules.js`, and both are tested with the same `test/cases.json`.

### Handing over to the person

When a tab shows one of these, `read` gives nothing of the page. The bar asks the person in their language, and the model is told to say the same and to end its answer; the person writes when they are done. The model is also told never to ask for a password, a code or a card number.

| | Found by | Word |
|---|---|---|
| Signing in | a password field, or an address such as `/login` | `person_sign_in` |
| Second factor | a field for a one-time code, by `autocomplete` or its names in English, Hindi, German, French and Spanish; a field for 4 to 8 digits that is called a code or nothing; one that is called only "code" and is short or for digits; one that asks for "the 6-digit number"; four or more boxes for one sign each. Not one that names a year, an HSN or SAC code, a GSTIN, an invitation or a referral; a field in a head that the page shows is looked at too | `person_code` |
| CAPTCHA | a visible frame of reCAPTCHA, hCaptcha, Turnstile, Arkose or DataDome, until it is solved; a field called so | `person_captcha` |
| Paying | a card field, a visible frame of a payment company, or an address such as `/checkout` | `person_payment` |

The page is looked at with each `read`, not all the time. So the bar keeps its words until the next page or the next `read`.

### A command of the model

A command in a shell that starts `karya-browser --mcp`, or a script that reads the key, gets nothing since [each call needs the person's yes](#the-persons-yes). Beside that stands a guard for "Ask first" and "Allow file changes": a command, or a change of a file, that names `karya-browser`, `karya-computer`, `Karya Computer` or the app's data folder (`com.ks.code…`) is asked about every time and cannot be marked "Always allow this command". Under **Bypass** (D102), guarded commands are allowed too. This is decided at one place, where the questions of all providers arrive (`Ask::guarded`, called by `Turn::add`): Claude Code, Codex, Gemini and models by API. Quotes, `\`, `^` and line breaks within the name do not hide it, nor do capital letters.

**The guard goes by the name and stops no one who wants to get around it.** It does not find

- a name that is put together as the command runs: variables, `karya-b*`, `base64`, `find … -exec`, a script in any language that builds it;
- a copy or link under another name that such a command made before, or a program that the model wrote and that talks to the socket itself;
- a script of the project or one written in an earlier turn or by a helper in its own copy, when the command names only the script;
- files written after the person chose **Allow all file changes in this answer**: those changes are not shown to the app any more, so neither is a script that names a helper;
- what a provider's program runs without asking at all, because it takes it for reading only. Codex runs commands in its own read-only box; whether that box keeps them from the socket or pipe was not tried.

None of these gets an approval by that. What still holds even with one: only tabs that the person gave at that time, and all that this page says of sites, fields and buttons, since the extension checks that for every call. And every act shows on the page.

### What stays open to attack

**Three things first, in plain words:**

1. The whole way with the real certificate has not run yet. Its parts were tried one by one.
2. A program of the same user can start the genuine helper itself and play Chrome to it. It can then read what is approved at that time, but not act in the real browser.
3. The computer helper and the dictation helper still check the sender in the old way, by the socket (`mac_peer.rs`, `peer.rs`). No release offers them. They get a piece of work of their own before one does.

- **The yes itself** is only as good as the app. These can get calls approved without the person, each running as this user:
  - code that gets into the running app. The app is signed with the hardened runtime, and so is not open to a debugger or a foreign library; a flaw in it would be another way;
  - the app's or the helper's files replaced. On macOS the app's signature fails then, but a person's program can also replace the helper, which then asks nobody. On Windows the installed `ks-code.exe` can be written by every program of the user, and its path is all that is checked;
  - a program that may operate other windows (Accessibility on macOS, any program on Windows) and clicks **Allow**. The computer helper is one such program;
  - whoever has the private half of the certificate. It is our own, vouched for by nobody, so the check proves "signed by the same key as the helper" and no more.
- **The check of the helper proves the program, not that Chrome started it.** A program of this user can take the host's place, start our helper with a home folder of its own, play Chrome to it and lead the app there. It then gets what was approved at that time, also the text for `fill`, and the real extension does not work meanwhile. It cannot do anything in the browser by that. A program that only takes the place gets nothing.
- A command that the model runs at the moment of a yes can read the number of the answer from the list of processes and make the approved call first. It gets that one call, once, with its answer; the model's own is refused then.
- What is named above as not found still runs as a command; only the browser is closed to it. The computer helper has no such approval yet.
- A page can write a false name on a button, or act on a harmless click in a harmful way. A button outside of a form tells nobody what it does.
- What the model reads goes to its provider, as the app's notice says. A page that was read can lead it to ask for an `open` whose address carries what was read; the whole address is in the question.
- A site that signs the person in, asks for a code or takes money by other words than ours ("Book now", "Upgrade plan", a field called only "Number"), or with a picture puzzle of its own, is not recognised. The same holds for a button that pays and is called "Next".
- A frame of another site that the person never allowed is not looked into: a sign-in there is found only when it belongs to one of the known companies.
- A file is known by the end of its address or by `download`. A server can send any other address as a file too.
- A form may send what the page put into it unseen.
- An act that the page has begun cannot be taken back. Between the last look at a cancelled call and the page there are at most 2 seconds.
- A dialog that a page opens over itself makes everything outside it dead, also the bar, until the next call puts the bar into the dialog. The icon ends it all the same.
- Text that cannot be seen is left out when it is transparent, of no size, cut off by its own box, or outside of where one can scroll. White on white, text under another layer, and text that a larger box cuts off are read.
- Words that only a reading aid finds are taken as the name of a button without words of its own.

## The service worker's life

Chrome ends an idle worker after 30 s. An open `connectNative` port keeps it (since Chrome 105), and Chrome keeps the host for as long as the port is open. So the port is opened with the first tab that is given and closed with the last one, and **what was given is only in the worker's memory**: when the worker, the host or Chrome ends, nothing is given. There is no silent reconnecting. Listeners are set while the worker loads, or Chrome could not wake it.

**Clicks and typing** are events made by the script, with `isTrusted` false, so some pages ignore them: the answer says that it was done, not that the page took it. The way around is the `debugger` permission, which Chrome cannot ask for later and which opens everything: not taken.

**Pictures,** if they come, need `activeTab` or `<all_urls>` in Chrome; leave for the one site is not enough. `activeTab` comes with the click on the icon and goes when the tab changes its site.

## What the app has to do

Built on 2026-12-20 as the shared page [Extensions](extensions.md), but for Windows, where the key below is not written yet: that waits for the owner's word. `<data>` is the app's data folder, `<program>` is `<data>/extensions/karya-browser/karya-browser` (`.exe` on Windows). The program and the extension's files, as `scripts/pack-extension.mjs` puts them into a new folder, come in one archive from the app's release, not in the app.

| Step | The app | Afterwards |
|---|---|---|
| **Install** (Settings, Extensions, Browser helper) | 1. fetches and checks the archive, and puts it in its place; Chrome loads `browser-extension` in there. 2. writes the host manifest, see below. 3. adds the server to `mcp.toml`, with `enabled = false`; a server `browser` of the person's own stays and is named as the reason. 4. shows the person's steps and a button that opens the folder | off; nothing runs |
| **Turn on** | changes `enabled` to `true`, as the switch of any shared server does. Before that it looks whether the manifest names `<program>`, and writes it again if not, as after the app was moved | the next answer has the tools |
| **Turn off** | changes `enabled` to `false`. The manifest stays, so that the extension can say what is missing | the next answer has none. A tab that is given stays given until the person stops it |
| **Update** | by a click, when its version is not the app's: the archive of the new release takes the old one's place. It tells the person to press the reload arrow in `chrome://extensions`; Chrome also takes them with its next start | an old extension with a new program is refused and shows "not connected" |
| **Uninstall** | 1. removes the entry from `mcp.toml`. 2. removes the manifest, and on Windows its key. 3. removes `<data>/extensions/karya-browser` and `<data>/browser`, each only under that exact name and never through a link. 4. tells the person to remove the extension in Chrome: no program may do that | nothing is left; a host that runs ends with the extension |

All of it happens on a click in Settings and never at the app's start. The entry:

```toml
[[server]]
name = "browser"
command = "<program>"
args = ["--mcp"]
enabled = false
```

**The host manifest,** `com.ks.code.browser.json`, as `host_manifest` in `lib.rs` makes it:

```json
{
  "name": "com.ks.code.browser",
  "description": "Karya Code: browser helper",
  "path": "<program>",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://ehlgbakgofnhhpojcepfiaphbcfkocaj/"]
}
```

| | Where |
|---|---|
| macOS | `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/com.ks.code.browser.json`. The last folder is made when it is missing; without `Google/Chrome` there is no Chrome and nothing is written |
| Windows | the file is `<data>\browser-extension-host\com.ks.code.browser.json`. Its whole path is the default value (`REG_SZ`) of `HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ks.code.browser`, written with `reg.exe add … /ve /t REG_SZ /d … /f` and removed with `reg.exe delete … /f`. Only when `%LOCALAPPDATA%\Google\Chrome` is there. Uninstall removes that folder too |

Only for this user, never for the whole computer. Edge and others have folders of their own and come later. Chrome for Testing has `~/Library/Application Support/Google/ChromeForTesting/NativeMessagingHosts/` since version 146. On Windows it has no key of its own: it names the one of Chrome and `HKCU\Software\Chromium\NativeMessagingHosts`, which Chrome itself does not name, so tests use that one.

## What the person does

Once:

1. In Karya Code: Settings, Extensions, Browser helper, **Install**. Then **Open folder**, which shows `browser-extension`.
2. In Chrome: type `chrome://extensions` into the address bar, and turn on **Developer mode** at the top right.
3. **Load unpacked**, and choose the folder `browser-extension`. "Karya Code" is in the list, with the ID `ehlgbakgofnhhpojcepfiaphbcfkocaj`.
4. Click the puzzle sign beside the address bar, and the pin beside Karya Code, so that its icon can be seen.
5. In Karya Code, turn the browser helper on.

Each time:

1. Open the page, and click the Karya Code icon. For a new site Chrome asks; choose **Allow**.
2. The icon shows "ON", the tab is in the group "Karya", and the bar is on the page.
3. Ask Karya Code about the page. It asks before every look at it.
4. **Stop** on the bar, or a click on the icon, ends it for all tabs.

The folder has to stay where it is: Chrome reads it from there. Chrome may remind people of extensions in developer mode now and then.

**The ID** comes from the public `key` in the manifest, so it is the same on every computer. The private half was never stored; an unpacked extension needs none. The Web Store gives an entry an ID of its own, unless the key's private half goes along with the first upload: then a second ID stands in `allowed_origins`, or a new key is made before anybody uses this one.

**DEV** is apart in everything, so both can be on one computer: the crate's feature `dev`, and `node scripts/pack-extension.mjs --dev <new folder>`.

| | Production | DEV |
|---|---|---|
| Data folder | `com.ks.code` | `com.ks.code.dev` |
| Name for Chrome | `com.ks.code.browser` | `com.ks.code.dev.browser` |
| Extension | "Karya Code", `ehlgbakgofnhhpojcepfiaphbcfkocaj` | "Karya Code DEV", the ID in `extensions/chrome/dev.json` |

A DEV program holds `com.ks.code.dev`, which `scripts/check-production.mjs` looks for in a production one.

**From Garuda Downloader** come the fixed ID, the origin check before the first byte, the manifests and the `reg.exe` way. Different here: no site at the installation, no cookies or downloads, a connection that stays open, no fallback folder in `/tmp`, and no Tokio or `windows-sys`: the pipe and the look at who called are ten calls and one structure declared by hand (`link/windows.rs`).

## Dependencies

**None is needed, and none was added.** The new crate uses `serde` and `serde_json`, which the app has. This is what could be added; the owner decides. Sizes are of the packed crate or the unpacked npm package.

| Package | Version | Licence | In the lock file | Size | For | Without it |
|---|---|---|---|---|---|---|
| `windows-sys` | 0.61.2 | MIT or Apache-2.0 | yes, through others | 2.5 MB | named pipe and the user check on Windows | done: by hand, as for the Credential Manager |
| `interprocess` | 2.4.11 | 0BSD or Apache-2.0 | no | 157 KB | one interface for socket and pipe | `std` on macOS, the above on Windows |
| `getrandom` | 0.4.4 | MIT or Apache-2.0 | yes, through others | 51 KB | the one-time key | done: `/dev/urandom`; `ProcessPrng` by hand |
| `rmcp` | 3.16.0 | Apache-2.0 | no | 849 KB, and Tokio | the MCP side | done: four methods over lines of JSON |
| `url` | 2.5.9 | MIT or Apache-2.0 | yes, through the window | 90 KB | reading addresses | done: a strict reader that refuses instead of repairing |
| `typescript` (npm) | 7.1.2 | Apache-2.0 | no | 4.3 MB, and one program for the system | types in the extension | plain JavaScript modules, no build step |
| `@types/chrome` (npm) | 0.3.10 | MIT | no | 0.8 MB, and `@types/har-format` | types of Chrome's functions | none |
| `puppeteer-core` (npm) | 26.3.0 | Apache-2.0 | no | 6.7 MB, and six more | tests in a real browser | Chrome's `--remote-debugging-pipe` with Node alone, as Garuda does |
| Chrome for Testing (download) | current | Google's terms | no | not measured | a browser for tests that is not the person's | the installed Chrome with a throw-away profile |

## Tests

- **The program** (`cargo test -p ks-code-browser`): framing, broken input, messages, rules, the protocol. `tests/whole.rs` starts the real program twice and plays Chrome on one side and Karya Code on the other: a read there and back, rights of the files, used, wrong and missing keys, twelve callers at once, a caller that leaves, two hosts, a killed host, a folder that is open to others. `examples/app.rs` stands for the window; on macOS it is signed ad hoc, so most of this runs only with `--features dev`. **The yes:** calls without one, with a wrong or no answer, for another call or other arguments, a second time, after its time, after Stop, after the app was killed, and approvals from other programs, from one called `karya` and from one whose name only begins like the app's. The production program also refuses one that is signed ad hoc with the app's own name.
- **The extension** (`npm test`): the rules, the manifest, the worker against a stand-in for Chrome, and the scripts for the page against plain objects that stand for a page. When the program is built, also the worker and the real program together.
- **In a real browser** (`extensions/chrome/test/browser.test.mjs`): the packed extension, the real program and a page of Node's own web server, in a Chrome without a window, with a home folder and profile of its own that are removed afterwards. It uses the DEV program (`cargo build -p ks-code-browser --bins --examples --features dev`), and runs only when `KARYA_TEST_CHROME` names a Chrome for Testing, and refuses one in `/Applications`; `KARYA_TEST_SLOW=1` adds the 40 seconds for the worker's life. Never the person's own Chrome.
- **After the reviews of 2026-12-20:** each finding has a test that failed before: names without what was typed, nested parts, a link that changes when the bar comes, fields behind long texts and in frames, fields of a form that hide the form's own properties, unseen text, rows that are used again, a caller that leaves while the page hangs, and (`src/shell_test.rs`, `turn.rs`) commands that name a helper. The reviewer's own pages were run again too. On macOS only.
- **On Windows:** the crate's tests, built on the Mac for `x86_64-pc-windows-gnu` and run on a real Windows 11. `KARYA_TEST_PROGRAM` names the program there. The browser test runs there too, from the Mac over ssh, with the DEV program and extension: `KARYA_TEST_PLACE` names a module that says how (`browser.mjs`). The host's entry is in the registry only while the browser runs. Chrome for Testing writes a key of its own, `HKCU\Software\Google\Chrome for Testing`, which is removed afterwards; the registry is compared with a copy from before.
- **Proven so, 2026-12-20,** with Chrome for Testing 159.0.8154.112 on macOS and on Windows 11 (there the DEV variant): the icon, the group and the bar; the bar on the next page, over a dialog, under a strict content policy and after the page removed it; that a click made by the page does not press Stop and a real one does; the hand-over, also for a password in a closed part and a transparent field for a code; a tab that goes to another site and comes back; that no secret of the page is in an answer; that the worker stays for 40 idle seconds; clicks, filling of each kind of field, sending a form, opening, and each refusal.
- **Who spoke, on macOS** (`who_spoke_is_believed_and_not_who_is_there_afterwards`): real programs send an approval and then become the genuine app, start it with its output in their place, or have it running from before. They are looked at only when the genuine app runs, as if they had stopped the helper meanwhile. Against the check by the socket the first two of three such attacks were believed; now none is, and the genuine app itself is. `whoever_takes_the_hosts_place_learns_nothing` is the other way round.
- **The yes, not proven:** the whole way with the real certificate: the first DEV build of the release workflow has to show it. The check of name and certificate was tried with a certificate made for that: the right app was believed; one with another certificate, another name or signed ad hoc was not. On Windows 11 it was shown on 2026-12-20, production and DEV, three times each, that an end of the pipe that was handed on stays that of who opened it (`an_end_that_was_handed_on_stays_that_of_who_opened_it`), and that the app gives nothing to a program in the helper's place. The check of the app on Windows was run on a real Windows 11 on 2026-12-20, as the normal user in their session, production and DEV, three rounds each: the stand-in at the app's path is believed; another program beside it, the app's own program in another folder, and a direct `--mcp` are not. A process that began after the connection, and one that has ended, are nobody: shown with a moment before the process's start in place of a number that was really given twice. The folder of the app was one of the test's own, not the installed app.
- **Not proven:** Chrome's own question for a site. No debugging command answers it, so the test gives the leave beforehand on the test browser's own `chrome://extensions`, with the manifest as it is. That needs a person once, as do the look of the bar and of the group in a window; real reCAPTCHA and payment frames; pages built with React and the like. The 15 minutes were tested with a clock that the test moves, not in real time.
- **Chrome for Testing is not signed by Google,** neither for macOS (only the mark that the linker puts on each arm64 program, so `codesign --verify` and `spctl` refuse the app) nor for Windows (`Get-AuthenticodeSignature`: `NotSigned`). Nothing was lost while unpacking: all 348 files have the archive's checksums, and the archive holds no signature. The size and the MD5 that Google's server names are the only proof.
- **In the app** (`bypass_asks_before_each_tool_of_the_browser_helper` in `src/shell_test.rs`, not on Windows): the window with Bypass, this program from `mcp.toml`, and a test model by API that calls each tool. Each one asks, with all that is sent; nothing reaches the extension before a yes, nor after a no; and there is no tool that the test does not know. The test runs as a copy of itself that is signed ad hoc with the app's name: built with `--features ks-code/dev` the calls are done after the yes, and as production each is refused even then. Not tested so: the providers' own programs, which have tests of their own for shared servers. Open: after Uninstall no file is left.

## Milestones

| | What | |
|---|---|---|
| 1 | the program: host, socket, key, MCP side, with `tabs` and `read`; the group, the bar, the hand-over; the Windows pipe | done |
| 2 | `click`, `fill`, `open`; DEV identity; packing | done |
| 3 | Install to Uninstall in Settings; a round by hand in Chrome on both systems | the page is built; the round and the key on Windows are open |
| 4 | reading a long page in parts; waiting for a text; pictures | the app's own client shows only text: "[image is not shown]" (`mcp_client.rs`) |

No milestone needs a new dependency.

## Built so far

- **Program:** `frame.rs`, `message.rs`, `policy.rs`, `link.rs` (socket, pipe, key, who the app is), `approvals.rs`, `host.rs`, `mcp.rs`, `main.rs`. It is not in `default-members`, so a plain build does not make it.
- **Extension:** `session.js` (what was given, the group, the connection), `page.js` (what runs in the page), `reading.js` (hand-over, the text for the model, and what is not clicked or filled), `policy.js` with `rules.js`, texts in English and Hindi. Permissions: `activeTab`, `nativeMessaging`, `scripting`, `tabGroups`.
- **Packing:** `scripts/pack-extension.mjs`.

## Decisions

The owner took all recommended answers on 2026-12-20.

| | Question | Answer |
|---|---|---|
| 1 | Web Store, or unpacked? | unpacked for the first version; the store later, as *unlisted*. It needs a developer account with a fee, a privacy page and a review |
| 2 | May reading a given tab go without a question for one answer? | no: every call asks, until use shows that it is too much |
| 3 | Are sites remembered? | Chrome's leave for the site stays, the tab is given anew each time |
| 4 | May the person let a refused site through? | no, not even by a setting; wrong entries are corrected in the list |
| 5 | Screenshots in the first version? | no: text first, pictures when the app's client can show them |
| 6 | Any of the dependencies? | none: what they were for is written and small |
| 7 | Chrome for Testing as a download for tests? | yes, outside the repository, so that tests never touch the person's Chrome |
| 8 | Other browsers? | Chrome alone first, then Edge |
| 9 | May a tab that went to another site to sign in be given again by itself when it is back? | yes, within 15 minutes, as built; without it the person clicks the icon again after every sign-in |
