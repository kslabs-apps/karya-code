# Changelog

All notable changes to Karya Code. Versions follow [SemVer](https://semver.org/); the version comes from the git tag.

## [Unreleased]

## [1.10.1] - 2027-01-02

### Added
- **Offline issue ledger & Settings support panel (Spec 96, A7):** added local-only user notes and a structured fault journal under Settings, wired to real `DbLockRetry`, `OpDiskFull`, and `ShellHelperTimeout` callers across `ledger`, `compact`, `mcp_client`, and `shell` (`CD-176`).

### Changed
- **Updated `ks-core` pin to `v0.44.4`:** refreshed the Rust `ks-utility` pin and `Cargo.lock` to `v0.44.4`.
- **Release workflow default:** `KS_BUILD_PLACE` now defaults to `'own'` in `.github/workflows/release.yml` so hosted package/publish jobs are skipped unless explicitly set to `'github'`.

### Fixed
- **Safer ledger rewrites & live-handle reopen (`CD-175`):** added shared/exclusive `conversations.open.lock`, `file_id`-based stale-handle detection and clean reopen in `own()`/`refresh()`/`commit()`, owner-locked `recover_rewrite_files`, and owner-locked `.old` cleanup in `unlock_as`.
- **Windows `Path` import fix (`CD-175`):** imported `std::path::Path` in `link::windows::calls` for `file_id`.
- **Directory-scoped always-allow (`CD-177`):** commands with non-empty `ask.detail` (such as a non-project `cwd`) can no longer offer, save, or auto-approve an `"Always allow this command"` rule.
- **Concealed clipboard tag detection (`CD-178`):** `PaletteAction::AddClipboardClip` now checks macOS `NSPasteboard` and Windows clipboard concealed/transient markers so secret clips are tagged and skipped when bundling.
- **Live circuit breaker & deterministic tool schemas (`CD-179`):** wired `EditCircuitBreaker` into `web_work::Work::carry_out` (escalating on edit #6+ to the same file and resetting on passing test runs), `serialize_tool_schemas` into `tools/list`, and canonical sorted `tools_json`.
- **HTML→Markdown compaction (`CD-180`):** added a `looks_like_html` guard and wired `html_to_md` into browser and MCP `text_of` paths to strip `<script>`, `<style>`, and `<nav>` bloat.
- **Adaptive post-action UI-settle (`CD-181`):** wired non-destructive `settle_snapshot` and `wait_for_desktop_settle` (`<= 400 ms`) after successful actions in `ks-code-computer` without invalidating cached handles.
- **Dismiss clears Windows rollback marker (`CD-182`):** clicking Dismiss on a rolled-back update notice now calls `engine::clear_rolled_back` so both macOS `failed-update.json` and Windows `failed-install.json` are removed.

## [1.10.0] - 2027-01-01

### Added
- **Multi-folder workspaces:** open and work across multiple project folders in a single workspace with unified file, search, and agent context.
- **Local `MLX` / `llama-server` `tok/s` presets:** built-in speed and context presets for local inference servers with live tokens-per-second visibility.
- **Read-only Live Pill AI Quota card:** view remaining AI quota right from the live status pill without leaving your work or changing settings.
- **Skill / MCP Supply-Chain Shield:** inspects local skills and MCP configurations for risky scripts, privileged settings, and supply-chain anomalies before they are used.
- **6-Edit Circuit Breaker:** automatically pauses runaway edit loops after six repeated edits to the same target so you can review before continuing.
- **HTML→Markdown stripper:** cleans fetched web pages into compact Markdown to reduce noise and token usage.
- **`<=400ms` UI-settle detector:** waits cleanly for UI state transitions to settle during automated checks and verification.

### Changed
- **Smaller Mac download (`-format ULMO`):** macOS disk images now use ULMO (LZMA) compression for smaller downloads.
- **Fast stress-test suite:** streamlined stress-test coverage for faster, more reliable pre-release verification.

### Fixed
- **Windows `02a` fix:** resolved the Windows `02a` failure uncovered by the stress-test suite.

## [Windows 1.9.1] - 2027-01-01

### Added
- **Connected Computers with an optional Tailscale switch:** connects faster by keeping the first working route without waiting on slower ones. Tailscale addresses (IPv4 and IPv6) are off by default and only connect when you turn on **Allow Tailscale addresses** and Tailscale is connected on this computer.
- **Agents view & live status in the tray:** see each agent's running tool, token count, context usage, helpers, and a **Permissions in this answer** summary. An optional live status pill in the tray shows how many agents are running or waiting for you.
- **Full-text conversation search (`Ctrl+Shift+F`):** search across conversation titles, messages, thinking, tool calls, and tool outputs with clear result tags.
- **Paused queue bar when stopping an agent:** queued messages pause in a dedicated bar so you can review, resume, or clear them without sending anything by mistake.
- **Auxiliary fast model & session spend cap:** pick a fast cloud or local model for quick background tasks in Settings, along with an optional per-session spend cap shown as a pill.
- **Skill Shield safety warnings:** checks local skill folders for scripts, privileged settings, and risky shell instructions, with auto-execution always disabled.
- **Quick utilities palette (`Ctrl+K`):** type a port like `:3000` to inspect what is listening and stop non-protected processes, or open **Paste Deck** to bundle clipboard clips into Markdown safely.

### Changed
- **Smaller, faster conversation store & faster search:** conversations are compressed before encryption, large tool outputs load on demand, and project search reads files in parallel across four threads.
- **Clearer stop feedback for connected computers** and **updated `ks-core v0.42.1` release pin** (replaces failed `windows-v1.9.0` tag).

### Fixed
- **Live terminal stays responsive**, **concurrent Windows named-pipe connections retry cleanly**, **Windows tray icon uses `ptr::without_provenance(1)` cleanly on Rust 1.100**, and **screen-reader labels** added in the Agents view.

## [macOS 1.9.1] - 2027-01-01

### Added
- **Connected Computers with an optional Tailscale switch:** connects faster by keeping the first working route without waiting on slower ones. Tailscale addresses (IPv4 and IPv6) are off by default and only connect when you turn on **Allow Tailscale addresses** and Tailscale is connected on this computer.
- **Agents view & live status in the menu bar:** see each agent's running tool, token count, context usage, helpers, and a **Permissions in this answer** summary. An optional live status pill in the menu bar shows how many agents are running or waiting for you.
- **Full-text conversation search (`Cmd+Shift+F`):** search across conversation titles, messages, thinking, tool calls, and tool outputs with clear result tags.
- **Paused queue bar when stopping an agent:** queued messages pause in a dedicated bar so you can review, resume, or clear them without sending anything by mistake.
- **Auxiliary fast model & session spend cap:** pick a fast cloud or local model for quick background tasks in Settings, along with an optional per-session spend cap shown as a pill.
- **Skill Shield safety warnings:** checks local skill folders for scripts, privileged settings, and risky shell instructions, with auto-execution always disabled.
- **Quick utilities palette (`Cmd+K`):** type a port like `:3000` to inspect what is listening and stop non-protected processes, or open **Paste Deck** to bundle clipboard clips into Markdown safely.

### Changed
- **Smaller, faster conversation store & faster search:** conversations are compressed before encryption, large tool outputs load on demand, and project search reads files in parallel across four threads.
- **Clearer stop feedback for connected computers** and **updated `ks-core v0.42.1` release pin**.

### Fixed
- **Live terminal stays responsive**, **concurrent connections retry cleanly**, and **screen-reader labels** added in the Agents view.

## [1.9.0] - 2026-12-31

### Added
- **Connected Computers with an optional Tailscale switch:** connects faster by keeping the first working route without waiting on slower ones. Tailscale addresses (IPv4 and IPv6) are off by default and only connect when you turn on **Allow Tailscale addresses** and Tailscale is connected on this computer; ordinary home-network addresses and the pinned key stay required. If you connected over Tailscale in 1.8.0, turn that switch on to reconnect.
- **Agents view & live status next to the clock:** see each agent's running tool, token count, context usage, helpers, and a **Permissions in this answer** summary showing what was auto-allowed, approved by you, denied, or waiting. An optional live status pill in the menu bar or tray shows how many agents are running or waiting for you.
- **Full-text conversation search (`Cmd+Shift+F` / `Ctrl+Shift+F`):** search across conversation titles, messages, thinking, tool calls, and tool outputs with clear result tags.
- **Paused queue bar when stopping an agent:** when you stop a run with queued messages waiting, they pause in a dedicated bar so you can review, resume, or clear them without sending anything by mistake.
- **Auxiliary fast model & session spend cap:** pick a fast cloud or local model for quick background tasks in Settings, along with an optional per-session spend cap shown as a pill.
- **Skill Shield safety warnings:** checks local skill folders for scripts, privileged settings, and risky shell instructions, marking clean skills as verified and showing warning badges when something needs attention. Auto-execution is always disabled.
- **Quick utilities palette (`Cmd+K` / `Ctrl+K`):** type a port like `:3000` to inspect what is listening and stop non-protected processes, or open **Paste Deck** to bundle clipboard clips into Markdown while skipping concealed and password-manager clips automatically.

### Changed
- **Smaller, faster conversation store:** conversations are compressed before encryption, large tool inputs and outputs are loaded only when needed, and older stores compact in the background while keeping your chats encrypted.
- **Faster project search:** searches read files in parallel across four threads before splitting them into lines.
- **Clearer stop feedback for connected computers:** when it is unclear whether a stop finished on another computer, Karya says so and asks you to check before trying again.

### Fixed
- **Live terminal stays responsive:** joining a running conversation from a terminal no longer stalls input handling.
- **Concurrent Windows connections:** temporary busy-pipe errors retry automatically instead of failing right away.
- **Screen-reader labels:** added accessible labels for permission counts in the Agents view.

## [1.8.0] - 2026-12-29

### Added
- **Work goes on without the window:** close it while an agent works, and Karya hides and finishes the work. Click it to come back. When all is done, it closes itself.
- **Updates wait:** "Install when finished" installs an update after the last answer.
- **Continue:** an answer that was cut off by a restart, a crash or an update goes on with one click.
- **The computer stays awake** while an agent works. The screen may go dark.

### Fixed
- **Installing an update** no longer cuts off running answers without asking.
- **Notices on Windows** also come when Karya is minimised and no other window is open.
- **A summary that could not be saved** says so.

## [1.7.0] - 2026-12-29

### Added
- **Files pane on the right:** see what changed in the project and all its files. New, renamed and copied files are listed, also when the project is a folder inside a larger repository.
- **An empty chat offers three examples** to start with.

### Changed
- **New look:** one row at the top, one set of icons with their names on hover, Settings at the bottom left, and chats with their time and state.
- **Answers are easier to read:** headings, lists, tables and coloured code; your own messages stand at the right; steps are folded into one line.
- **The message box grows** as you write, with a quiet line of choices below it. In a small window the choices stay as icons.
- **Notices open the right chat:** a click brings Karya to the front with the chat that waits, on the Mac and on Windows. The Mac shows them under Karya's own name and icon, and a finished answer says "The answer is ready".
- **The title bar follows Karya's own theme**, light or dark.

### Fixed
- **Suggest my next message:** when Claude or Codex gives no suggestion of its own, Karya asks one short question instead of staying silent. Settings says when suggestions come.
- **The number of waiting chats** is in the window's title also while the window is minimised.
- **Keyboard focus:** a button reached with Tab keeps its text readable.

## [1.6.2] - 2026-12-26

### Changed
- **The Mac no longer asks for the Keychain password at each start or after each update:** every version keeps the key to your chats in a Keychain entry of its own, and hands it to the next version during an update. The update to this version asks one last time; "Allow" is enough. Your chats stay encrypted. If the Mac has to ask, Karya says why first, and after "Deny" there is **Try again**. On Windows nothing changes.

## [1.6.1] - 2026-12-25

### Added
- **Clear all chats, Archive, and permanent Delete:** **Clear all** stays visible beside search (muted when there are no chats) and works via `/clear all` with an optional tick box to remove projects while keeping models, keys, and settings. Archive or delete any chat from its row or with `/archive` and `/delete`, undo archiving for 5 seconds, and restore or delete chats from the collapsible **Archived** section. Uses a crash-safe ledger rewrite preserving the ledger UUID and model keys, and removes all waiting rows (including **Review**) for deleted chats while resetting the unread badge on Clear all.
- **`/clear` divider, working `/` menu, and `/new`:** `/clear` places a `"New start"` divider with Show/Undo controls, every command in the `/` menu works, and `/new` starts a fresh chat in the same project and model immediately.
- **`/btw` side pane:** open a side question in a right-hand pane using the main chat's model without leaving your conversation (respecting `/clear` and `/compact` cutoffs, toggling cleanly with the Agents pane, and closing on chat switch, archive, or delete).
- **Peer reviewer (Spec 40) & Antigravity own agents:** pair a second model to review work after real edits with a live status bar and Stop control, and see Antigravity's own agents in `/swarm` with elapsed time.
- **Swarm task circles:** live `Running X · Completed Y` summary counts with green Completed indicators.
- **Paste and drop pictures in chat:** attach images straight into the composer (with ref-count-safe cleanup on delete, branch copy, and undo reload).
- **Cross-message select & copy:** select and copy text across multiple messages in the main and side-by-side panes.
- **`"Undo from here"`:** restore project files from snapshots taken before turns, reporting any files skipped because they changed since.
- **`"Install all"` for extensions:** install all available extensions in one action.
- **Problem reporting & journal:** **Help → Report a problem** on macOS, a **Report a problem** button in the sidebar footer for Windows, a Report a problem button on failed answers, and **`"Add this to the journal"`** (`/journal`).
- **Persisted `"Compact at"` & opt-in wait sound:** saves your automatic compaction threshold across restarts and lets you enable a sound when Karya waits for you.

### Fixed
- **Short-chat `/compact` & `/clear` while running:** manual `/compact` handles short threads and leading non-message events (like model switches) cleanly, and `/clear` while an answer runs shows `Wait for the current answer to finish before clearing` instead of doing nothing silently.
- **`!command` badge & paste guard:** distinguishes `"Sent with next message"` (`!`) from `"Local only — not sent"` (`!!`) and blocks pasted `!cmd` lines so commands must be typed by hand.
- **Structured tool calls in history:** preserves structured tool calls when reloading past turns.
- **New project folder picker & Agents view:** improved folder picker, `Wide view` / `Wider` sizing, and preserved `This project` / `All projects` filter across refreshes.
- **`Cmd+Q` quit prompt:** checks open windows before quitting when a conversation or helper is working.
- **Windows alerts (`AppUserModelId`):** registers the `AppUserModelId` under `HKCU` so Windows toast notifications show reliably.
- **Windows `Clear all` / Delete rewrite (`FlushFileBuffers`):** fixes `os error 5` when syncing and verifying the rewritten ledger database on Windows.
- **Combined Tasks in order Review card:** keeps chain steps advancing automatically and collects one clean Review card without interrupting with step-helper rows.
- **Late `Always allow` from Terminal/Phone:** rejected immediately at entry to `answer_attention_from_at`, before stopped-waiting restart handling.
- **Release workflow:** passed `--dir "$RUNNER_TEMP/own-verify"` to `release-verify.mjs published`.

## [1.6.0] - 2026-12-25

### Added
- **Model-written `/compact`:** summarizes older messages off the window thread with a visible **Stop** button, Undo, post-`/clear` safety, token-budget chunking, provider consent check, and optional automatic compacting when a conversation fills up.
- **Question before quitting & `"Needs you"` count:** warns before closing or quitting while a conversation or helper is working, shows how many conversations wait for your reply in the window title, and shows a 3-level cached Agents pane with a 3-column wide view (`This project` / `All projects`) and repeat notices.
- **Three ways to allow & `ask_person` (D102 / D103):** exact `(folder, command)` `"Always allow this command"` persisted per project, confirmed **Bypass** mode (amber pill to turn off mid-answer; choices still wait), read-only `karya waiting` CLI command, and structured `ask_person` choices/text input for models that support tools (Claude, Codex, Web models; honest note for Antigravity).
- **Write while the agent works:** queue follow-up messages during a running answer (sealed across restarts; Edit/Remove bar; Stop restores queued text in order without auto-sending).
- **`@` mentions & `"Send to…"`:** reference another non-private conversation's last answer in the same project (capped at 2,000 tokens, untyped) or send an answer straight to another chat's composer.
- **Comment on changed lines:** inspect git diffs in the new Changes view, attach comments to specific lines, and send them together as one message (preserving stale-line notices).
- **`!command` and `!!command`:** run a one-line shell command in the project folder to attach capped output (32 KB) to your next message (`!`) or view it locally without sending or storing (`!!`).
- **`karya` in any terminal (Spec 28):** attach a live terminal view to running conversations over the local guarded door (`live.sock` / pipe), with Devanagari grapheme-safe wrapping, Light/Dark/Plain themes, fixed bottom status line, Agni Forge-first launch, and Mac Settings `"Install CLI command"`.
- **Agents writing to each other (Spec 14 pt 2):** sealed inter-agent mailbox with `list_chats`, `message_chat`, and `wait_chat`, 20-message back-and-forth stop (reset on human send), idle `"Message from {name} · Start"` card, and the single rights check ensuring the receiving chat cannot hold more rights than the sender.
- **Tasks in order (Spec 29 §2):** sealed sequential task chains per project running each task as a helper from the previous branch (`CopyPlan::FromBranch`), retrying a failed check command once, pausing on questions/limits/Stop/restart, and collecting one Review row at the end.
- **Conversation groups & two side by side (Spec 29 §3):** collapsible project groups (create, rename, remove, move; saved in the project's sealed file with `1.5.0` compatibility) and a standalone second conversation pane with a movable divider (`0.25..=0.75`), active-side border, isolated Enter/Stop/Allow/Bypass actions, and automatic single-pane switch below 1,000 px.
- **Karya CodeSweep extension (Spec 30):** optional `karya-codesweep` extension crate for checking unused code, `let`/`const`, `var`, unreachable code, and syntax errors in JS/TS/JSX, Python, JSON/JSONC, TOML, and Rust (with `rustfmt` and whole-project `cargo check` warnings in an isolated cache), safe unused-code removal guarded by re-parse checks, whitespace-only safe formatting, `"Format whole file"`, and automatic external formatter detection. In `1.6.0`, CodeSweep checks main-conversation answers only (helpers come later).
- **Agni Forge terminal prompt & version gate:** detects Agni Forge at `%LOCALAPPDATA%\Agni Forge\ks-forge.exe` on Windows, opens commands in Agni Forge only from version `0.8.0` (older installs use the default terminal silently), and shows a localized install prompt only when the newest release is `>= 0.8.0`.
- **Suggests your next message:** after an answer Karya can show in grey what you may write next; Tab takes it, nothing is sent by itself. Off by default (Settings, General).

### Changed
- **Faster startup, search, and streaming:** deferred ledger indexing with larger cache, coalesced streaming redraws, `Condvar` helper waits (no polling while idle), and slimmer release build (`thin` LTO, `codegen-units = 1`, size-optimized log helper).

### Fixed
- **New project & Edit context form:** real editable text fields, native folder/file picker, real model ordering, inline validation errors, and no duplicate project on save failure.
- **Late answers & permits:** late replies to stopped-waiting `ask_person` / `Release` / `Permission` rows restart cleanly with their question and input field, late `"Always allow"` saves and permits the command once, unused late permits expire on completion/failure/Stop, and turning Bypass off mid-approval requeues the ask instead of hanging.
- **Translation audit:** fixed inline `#[cfg(test)]` truncation in `ks-code-cli::strings::tests::the_code_and_the_files_agree`, removed 4 unused keys, and added missing `project_form.edit_title` in English and Hindi.

## [1.5.0] - 2026-12-24

### Added
- **Agents pane:** see active and finished helpers side by side with elapsed time and token counts.
- **Stop & redirect helpers:** stop any running helper or send it updated instructions without restarting the conversation.
- **`/swarm`:** coordinate multiple helpers on a task together as one run.
- **Automatic switching at a limit:** when you set up an ordered fallback list in Settings, Karya Code moves on to the next model at a limit (counting new tokens only, and never looping back to a limited model without a reset time).
- **`/clear` with Undo and context view:** start fresh in a conversation with one click to undo, and inspect what is sent to the model.
- **Project rules with consent:** reads project `AGENTS.md` rules only after you approve them, with the question tied strictly to each conversation.
- **`"Select all"` for models of a key:** pick all chat models offered by an API key at once while leaving likely non-chat models unchecked.
- **Readable one-line tool calls:** tool activity is shown cleanly on a single line.
- **Window alerts:** optional system notice when Karya Code finishes or needs you while the window is in the background.

### Fixed
- Rules consent prompt now sends the current text in the input field for both Allow and Skip, and never leaks or overwrites prompts across conversations or projects.
- `/clear` `"New start"` divider now sits right where you cleared, above newer messages.
- Settings -> General -> `"Window alerts"` now wraps cleanly with the Agents pane open so its switch stays reachable.
- Waiting-notice fixes and flushing pending fallback token counts on quit.

## [1.4.0] - 2026-12-24

### Added
- **Hand-over at a limit:** when a leader or helper hits a provider limit mid-task, finished file edits stay safely saved on its branch and can be handed over to another model without losing work (including across restarts and crashes).
- **Model for helpers:** choose a separate model for background helpers in Settings.
- **Problem journal & Report a problem:** local encrypted journal (on by default, can be turned off in Settings) recording crashes, failed turns, hand-overs, and token counts (no prompts, answers, file paths, or keys ever stored or sent), plus a private `"Report a problem"` note saved locally (and viewable under `"Your saved reports"` in Settings for 30 days) alongside the public GitHub issue form.

### Changed
- **Lower Claude token use:** sends earlier conversation turns as separate content blocks so Claude reuses its prompt cache instead of rewriting it on follow-up turns.
- **Token counting:** OpenAI-compatible servers (such as NVIDIA and OpenRouter) are asked for stream usage across every tool round, retrying cleanly without `stream_options` on HTTP 400 or 422.
- Sends an honest `Karya-Code/<version>` `User-Agent` header.

### Fixed
- In-app updates preserve chats, models, keys, and settings (covered by automated update test).
- Checking for updates works more reliably.

## [1.3.1] - 2026-12-22

### Added
- Windows: the browser helper and dictation are now available in Settings, Extensions.
- Gemini (Antigravity): turning on Antigravity connectors in Settings now also loads your user skills and enabled plugin skills for the turn (without hooks, rules, or auth files).

### Changed
- Moved the Settings button to the top-right header of the main pane, keeping Open folder and Logs at the bottom of the left sidebar.

### Fixed
- Dictation: Automatic language detection now inspects the first 5 seconds instead of a full 30-second encoder window, cutting Windows CPU wait time roughly in half.

## [1.3.0] - 2026-12-22

### Added
- Dictation: Sanskrit, and "Any language (99 languages)", in the list of languages. Automatic now chooses between English, Hindi and Sanskrit, and still never writes Hindi in Urdu script.
- Dictation: while it listens, a live waveform of 11 bars above the prompt field shows your voice, in place of the flat level bar.
- Dictation: a soft tone when listening starts and stops. It follows your computer's volume and mute, and can be turned off in Settings.
- Dictation: after install, Settings, Extensions, Dictation shows a short setup card once, with the speech model recommended for this computer and a place for names and words that you often say.
- Dictation: export your words and corrections to `karya-voice-words.v1.json`, and import them on another computer. Import first shows what is new, what is there already and what is left out; your voice and what you dictated never go into the file.
- Connected Computers: two of your computers in the same network share threads, with no server in between. Pairing takes a PIN of 6 digits that works for 2 minutes, and both computers show the same signs before you agree. The connection is encrypted and each computer accepts only the other's own key. Up to 8 computers can be paired, and revoking one cuts it off at once. Only one computer writes in a thread at a time.
- The words of dictation go to your paired computers too. Each computer merges them into its own list, keeps every word once, and keeps the list encrypted with its own key. A word you remove on one computer is removed on the others.
- A page for Connected Computers in Settings: pair with a PIN, see your paired computers and who writes where, and revoke one.
- Connected Computers: the threads of a paired computer are listed under their project with the computer's name beside them. Open one to read it, with the answer as it is being written there; Stop asks that computer to stop it, "Continue here" moves the thread to this computer (a running answer is stopped first, after a question), and "Continue a copy here" starts a new copy when the other computer is off, gone or said no. A revoked computer's threads disappear at once.
- Connected Computers is an extension like the others, on the Mac and on Windows: install it in Settings, Extensions, turn it on, pair with the PIN, and choose for each paired computer which projects it gets. Private threads never go. The list of paired computers is kept encrypted on this computer. Nothing runs while it is off, and with nothing paired it runs only while you pair.

### Changed
- Settings are now in two panes: pick a section on the left (General, Models & Agents, Connectors & Servers, Project, Extensions, Updates & Support) and only that section is shown. In a narrow window the sections are a strip at the top. Project is there while a project is open. Everything that was in Settings before is still there.
- Extensions open with an overview of all of them: install or uninstall each, turn it on or off, or press Configure for its own page. All extensions are free.
- Dictation: where a speech model is downloaded from is now described without naming a company.
- Dictation: what the app and the dictation program say to each other is now a small crate of its own (`ks-code-voice-wire`). The app no longer depends on the program's crate, so no part of the speech engine can get into it.

### Fixed
- Windows: the app now opens again by itself after an in-app update.

## [1.2.0] - 2026-12-21

### Added
- The browser helper, for now only on the Mac: a model reads and uses the Chrome tabs that you give it, each step after your yes. Pages for signing in, paying and codes stay yours.
- Dictation, for now only on the Mac: speak into the prompt field in English, Hindi or both, turned into text on this computer. Install it in Settings, Extensions; your speech is not sent anywhere. Start it with the microphone at the right end of the prompt field, or Ctrl+Shift+Space. The first time, the Mac asks you for the microphone before anything is heard. A new install uses the finer speech model (874 MB), which wrote live speech more cleanly. In Settings you can add names and words that dictation should expect and write your way.
- The computer helper, on the Mac and on Windows: in Settings, Extensions, install it and choose the apps that a model may read, and, if you allow it, click and type in. On the Mac it asks you once before it first looks; a Stop button stays on the screen while it works.

### Fixed
- "Check for updates" now always shows what it found, with Install for a newer version. Until now it could keep saying "Up to date" until the app was opened again.
- Dictation in Automatic writes English in English and Hindi in Devanagari also when your own words have both scripts, and less often makes up words after you stop speaking.
- The computer helper on the Mac: for an app that you allowed with Ask First, macOS now asks you at the helper's first look, instead of the helper saying that it is not permitted.
- The computer helper on the Mac: with macOS 27.3's permission for single apps it can now also click, type and press keys in the apps that you allowed, instead of saying that it is not permitted. It does so through accessibility, in that app only; scrolling still needs control of the whole Mac, which it never asks for.
- The computer helper on the Mac: with control of the whole Mac, shortcuts such as Command+A are pressed again, instead of the helper saying that the keyboard has no such key.
- The computer helper on the Mac: after a shortcut such as Command+A, the Mac no longer goes on holding Command, which turned your next keys into shortcuts and made the helper refuse to type.
- When the folder of a project is gone, the app says so with its path, instead of saying that the provider's program is not installed.
- Text set in the prompt and search fields through accessibility (VoiceOver, Voice Control, other helpers) now appears there instead of being dropped.
- The browser helper is now known however its path is written (any case, with `.exe`, either slash), so its tools are approved only in the app's window, never through the `karya` command or Bypass.

## [1.1.0] - 2026-12-21

### Added
- Models can search the text of the project's files (`search_code`). What git ignores and files that may hold a password or key are left out.
- Servers (MCP) of your own for every model, in one file, `mcp.toml`. There are none until you write it, and each is off until you turn it on in Settings. Every call asks, also with "Bypass".
- Models of your own change files and run commands, each after your yes, and can give tasks to helpers.
- One address, many models: press "Choose from its list" and tick them. They share one key.
- A short profile of you and the notes that you pin are told to every model.

### Changed
- Windows: the `karya` command is a small program of its own, a third of the app's size.
- Long conversations use fewer tokens, and Claude keeps up to 400,000 of them.
- Less work while the window is behind another one: it reads the conversations every fifth second, and at once when it comes forward.

### Fixed
- Servers of your own models that stream only when they are asked to now do.

## [1.0.5] - 2026-12-20

### Fixed
- The tools that read a document by its headings now refuse files that git ignores or that may hold a password or key, such as `.env`.
- Updates on the Mac: the new version now stays when you take longer than a minute to answer the question of the Keychain. Until now the previous one came back.

## [1.0.4] - 2026-12-20

### Fixed
- Updates on the Mac: after **Install** the app now closes by itself and the new version opens. Until now you had to quit it yourself while it said "installing". To get this version from 1.0.1 or 1.0.3, do that once more.

## [1.0.3] - 2026-12-20

### Changed
- "Bypass" now says that connectors still ask. They always did.

### Fixed
- Gemini: what a killed app left of an answer is removed with the next question to Gemini, not after a day. Another open window and the `karya` command keep theirs.
- Gemini: with the switch for Antigravity's servers off, their tools are refused in Quick and Build too.
- Two updates of the same spec at the same moment never mix.

## [1.0.2] - 2026-12-20

Not published: it was built on a version of the shared library that was no longer the newest. 1.0.3 is the same app.

## [1.0.1] - 2026-12-19

The first version, for macOS (Apple silicon) and Windows.

- **Projects and threads:** open a folder as a project, keep several threads in it, search them all, and branch a thread from any message. A thread can go on with another model at any time.
- **Claude with your own plan:** through the Claude Code program that you install and sign in to yourself. It reads the project, and changes files and runs commands only as you allow: ask first (as it starts), allow file changes, or allow everything, for one thread and until the app closes.
- **Gemini with your own plan:** through Google's Antigravity program (`agy` 1.6.1 or newer) that you install and sign in to yourself. It asks before each change and each command, like Claude.
- **Models of your own:** on your computer (Ollama, LM Studio, llama.cpp) or with your own key (NVIDIA Cloud, OpenAI, Anthropic, Google, OpenRouter, DeepSeek, GLM, Qwen). They read the project's files and answer; they do not change files.
- **Plan → Spec → Build → Review:** let a model write a plan, turn it into a spec that can be tested, and lock it. Karya Code saves the locked spec in your project as `specs/<name>.md`, never over another file. The build keeps to it, and another model reviews the work against it with one click. When the spec changes later, **Update spec** shows what changes in that file before it is written, and the build keeps the file up to date with the work. You can also approve a plan and build it at once.
- **Helpers:** a model can give parts of the work to several others at once, each in its own copy of the project: 5, or 3, 8 or 12 as you choose in Settings. You decide what comes in.
- **Files:** the project's files beside your chats, with a preview, a button that puts a file's path into your question, and the git branch with the number of changed files. It works with any git host.
- **Your connectors, off until you turn them on:** a switch for each provider lets models use the MCP servers and connectors that you set up in its own program. You are asked before every call.
- **In the terminal too:** the `karya` command goes on with the same threads, and `karya://` links open them.
- **Log helper:** an extension that puts debug logs on the right line, and lists, comments and removes them.
- **Your conversations are encrypted** on your computer. The one key is in the Keychain or the Credential Manager; without it they cannot be read, so back it up with your user account.
- **Nothing goes out by itself:** no account, no analytics, and looking for updates is off until you turn it on or press the button.
- **English and Hindi, light and dark,** and everything can be used with the keyboard.

## [1.0.0] - 2026-12-19

Not published: the last check of the Windows installer started the `karya` command in place of the app. 1.0.1 is the same app, with another product name inside `karya.exe`, and helpers that always clean up after themselves when several stop at once.
