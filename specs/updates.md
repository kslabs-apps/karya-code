---
type: Specification
title: Updates
description: Looking for a newer version, what is checked before it is installed, and "Report a problem".
tags: [updates, privacy, security, settings]
---

# Updates

ks-utility's rules for every app ([app update](https://github.com/kslabs-apps/ks-utility/blob/main/specs/app-update.md), D67). This page says only what is this app's own. Code: `src/updates.rs` (no window) and `src/updates_view.rs` (Settings and the pop-up).

- **Off at first.** With the switch off the app asks nobody until "Check for updates" is pressed. With it on it asks once when it is opened, if the last answer is 3 days old and the last attempt 1 day.
- **Asked:** `updates.json` on the KS Labs site, under the key `karya-code`. After a check by hand that gets no answer there, GitHub's release list. The headers are `Accept` and `User-Agent: karya-code`, nothing about the person. `If-None-Match` names the ETag of the list that was read last, by the same version of the app; a `304` keeps the last answer, also an update that was put off.
- **"Check for updates" always says what it found** and shows **Install** for a newer version: also when a check is already running (that check answers), when the list is unchanged (`304`), and after a stopped download. It first takes the newer answer that another window of the app saved in `settings.toml` (CD-022).
- **The network is the system's `curl`**, started by its full path without its settings file: HTTPS only, also after a redirect, with a limit for every size. "Not now" ends it at once.
- **Before an installer is opened:** the list of checksums has to be signed by the suite's key, and the file has to match it. Otherwise it is deleted and the app says so. ks-utility then checks the app inside the disk image and replaces the running one; on Windows the installer opens and the app quits.
- **The pop-up** takes the focus to "Not now", so Enter meant for something else installs nothing. It does not come while an answer is being written, but at the next start.
- **While something runs** the pop-up offers "Install when finished" and "Stop and install now". The first downloads and installs when nothing has run, no question has waited and no text has been unsent for 3 seconds; an answer that begins during the download makes it wait again. The second cuts the answers off; they have Continue afterwards. No downloaded file lies around in between. While the app itself is replaced (`Step::Installing`), "Not now" is gone and no answer begins, also none from the terminal.
- **On the Mac the new version confirms its start** with its window, and then the old one is deleted. The old version [hands the ledger's key over](encryption.md#without-a-question) before the swap, so macOS has nothing to ask. If it asks all the same, the window that says why confirms the start; without that window the app confirms after 15 seconds of waiting, because it runs. Until 1.0.4 an answer after more than a minute brought the old version back (CD-019).
- **A DEV build** and one from source look for nothing and say so.
- Choices and the last answer are in `settings.toml`; a changed file cannot lead to another address.

**Report a problem** opens GitHub's form for a new issue in the browser, with only the version and the system in it.

Tested without a network, with a key made for the tests, and once by hand against the real site (`cargo test --lib -- --ignored the_real`): a signed list of a released KS Labs app, and a page saved as a file. **Whole updates** from one release to the next were done by hand on both systems since 1.0.3.
