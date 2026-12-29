---
type: Plan
title: Progress
description: Current build status and next actions for Karya Code (ks-code).
tags: [plan, progress, tracker]
---

# Progress

- Initialized 2026-12-16 via `new-app.mjs` (`rust-native`, platforms: `macos, windows`).
- **2026-12-16 — D56 1-Day `gpui` + Devanagari Verification Spike (`GO`):**
  - Verified standalone Apache-2.0 `gpui = "0.3.0"` + `gpui_platform = "0.3.0"` (`font-kit`, `runtime_shaders`) + `gpui_platform_apple = "0.3.0"` on crates.io with zero GPL-3.0 Zed editor crates (582 resolved packages audited).
  - Created decoupled `crates/ks-code-core` (pure Rust + `unicode-segmentation`, zero `gpui` dep) and `src/` headless `--probe` / `--selftest` + `DESIGN.md` window spike.
  - Verified CoreText Devanagari shaping, conjunct ligatures (`क्ष`, `त्र`, `स्त`, `न्द`, `म्प्य`), matra reordering (`हिन्दी`, `क्षत्रिय`, `टिप्पणी`), wrapping (`LineWrapper`), and rasterization with 0 `.notdef` tofu glyphs; documented `LineLayout::closest_index_for_x` / `WrappedLineLayout` raw-glyph index quirk and verified `ks-code-core::snap_to_grapheme_boundary` mitigation.
  - Measured `6.4 MB` stripped release binary, `11.55–12.40 MB` headless footprint, `2s` incremental rebuild, and green `cargo check --target x86_64-pc-windows-gnu`. See [D56 Spike Report](spike-gpui-devanagari.md).

- **2026-12-16, v0.1 slice, step 1 of 5 done:** the thread ledger in `crates/ks-code-core` ([ledger](ledger.md)).
- **2026-12-17, step 2 of 5 done:** the context compiler ([context](context.md)), provider descriptions as TOML, the adapter interface, the turn driver and a test provider behind the feature `fake-provider` ([providers](providers.md)). No network, no keys, no real provider.
- **2026-12-17, step 3 of 5 done:** the gpui window on the real ledger ([window](shell.md)): projects and threads, conversation, composer, settings, English and Hindi, light and dark, keyboard, window place. The test provider is only in DEV builds (feature `dev`); the production binary was searched for it and has none. The direct `anyhow` and `serde_json` dependencies are gone, and so are the spike's `--probe` and `--selftest`; its shaping check is now `tests/hindi_shaping.rs`. Clippy is clean for macOS and `x86_64-pc-windows-gnu`.

- **2026-12-17, step 4 of 5 done:** the DEV-only self-test on ks-utility's contract ([self-test](self-test.md)): 16 steps with a real window that is never shown, real restarts and a real kill in the middle of an answer. It passes on macOS; a production program is searched and has none of it. The updater exception stays: there is nothing released to update from.

- **2026-12-17, step 5 of 5 done:** CI on Windows, the bump and release workflows, the macOS disk image and the Windows installer ([building and releasing](release.md)), our own icon, the licence audit ([dependencies](dependencies.md)), READMEs in English and Hindi, and ks-utility's suite check passes. No workflow has run.

- **2026-12-17, published as pull request 1; first run on Windows:** all tests and clippy pass there, the self-test failed. Cause and fix: CD-002 ([issues](issues.md)). It works there.
- **2026-12-17, second run on Windows:** a real window opens, the self-test passes up to `languages` and failed at `window-resized`. Cause and fix: CD-003.
- **2026-12-17, merged to main:** all 16 steps pass on Windows, also from the installed MSI.
- **2026-12-17, saved conversations are encrypted (CD-001):** [encryption](encryption.md). The self-test has 18 steps now and passes on macOS.

- **2026-12-19, several apps on one ledger:** one owner writes, the others read along and can take over; a number checked inside every write keeps an old owner out ([ledger](ledger.md#several-apps)). The window does not use it yet.
- **2026-12-19, the first real provider:** Claude through the person's own Claude Code program, reading only ([providers](providers.md#claude)).

- **2026-12-19, updates and "Report a problem" in Settings:** [updates](updates.md). It uses ks-utility's next tag (`v0.33.0`), which is not published: until then the app builds only with `--config 'patch."https://github.com/kslabs-apps/ks-utility".ks-utility.path="../ks-utility/rust"'`, and the pin in `Cargo.toml`, `Cargo.lock` and `package.json` has to be moved when it is.

- **2026-12-19:** Quick, Plan, Build and Review ([ways of working](modes.md)): an approved plan is kept word for word, another model reviews with one click, and the person decides about every change and command. Checked with the real Claude Code program against a server that plays the model. The real macOS Keychain was checked by two processes (`KS_CODE_KEY_STORE_CHECK`, [self-test](self-test.md)).

- **2026-12-19, the `karya` command** ([command](cli.md)): the window and the command share one ledger and go back and forth. Tried on a Mac with the real Keychain, in a real terminal: plan, approve, review, a yes and a no, Hindi, Ctrl+C. The list is there in 85 ms. The links, the buttons that open the app or the terminal, and the new parts of the Windows installer have not run on a real system.

- **2026-12-19, helpers** ([helpers](workers.md)): up to three side by side, changes in copies, taken over by the person. The way to the tools was tried with the real Claude Code program and a server that plays the model.
- **2026-12-19, reading tools, notes, private threads, notice** ([lookup](lookup.md)).
- **2026-12-19, the log helper** ([logs](logs.md)): an extension, a program of its own, in the window and as `karya logs`.
- **2026-12-19, on the Windows test laptop:** a release program cross-built on the Mac (shaders compiled on the laptop, `GPUI_SHADERS_DIR`) passed all 18 steps of the self-test in 3 of 3 runs, the check of the real Credential Manager, and the `karya` command with an encrypted ledger.

- **2026-12-19, models of one's own** ([providers](providers.md#models-of-ones-own)): an address and a key, three ways of speaking, Settings in both languages. The release DEV programs pass the self-test 3 of 3 on the Mac and on the Windows test laptop, and a model's key is kept, given back for its own address only, and removed in the real Keychain and Credential Manager.
- **2026-12-19, Codex** ([providers](providers.md#codex)): the adapter, with a profile of its own, only in DEV builds. Tested with programs of our own that follow the published types. The app now checks every file of a change that it allows for a helper, not only the first. A separate review found 9 points; the ones that could be settled without the real program are fixed, the rest is under "To prove" in providers. Round of `8b2ce10`: Mac 3 of 3 and the Keychain, Windows test laptop 3 of 3, Credential Manager and 12 commands; a question to Codex is not sent before the person agreed.
- **2026-12-19, the real Codex** ([what is proven](providers.md#codex)): version 0.179.0 on a Mac, with a server on the same computer that plays the model. The limits hold, with GPT-5.5 and with three newer models that write scripts. One fault found and fixed: Stop left an approved command running. Round of `575821d`: Mac 3 of 3 and the Keychain, Windows test laptop 3 of 3, Credential Manager and 12 commands. Codex itself has not run on Windows.

- **2026-12-19, the real Gemini** ([what is proven](providers.md#gemini-through-antigravity)): Antigravity 1.6.1 on a Mac. The earlier adapter would have gone on in a mode that does not ask, if the program had offered none, and the variable for a profile of its own was ignored. Now no question is asked before the program says that it asks, the app's own rules hold besides, and it does not stand in the project, whose own hooks it would run. One thread, live: Gemini planned, wrote the spec, it was locked, Claude built and committed with the repository's own author and a Bitbucket remote, Gemini reviewed. A no, a yes and Stop were tried as well. It is in every build now; Codex stays in DEV builds.
- **2026-12-19, the Files view** ([files](files.md)).

**Not verified yet:** a real answer from Claude in the window (the adapter has had one, [providers](providers.md)). The app was never in front on a real screen, so the menu bar, the folder dialog, a real Hindi input method and VoiceOver are open.

## Next step

The DEV round on the Mac and the Windows test laptop with everything above; a real answer from Codex; a real model by address, here and elsewhere; then the model roles.
- **2026-12-19, real models of NVIDIA Cloud**, with a real key and a made-up sample project: seven questions each (a word in a file, arithmetic from a document, a rule with an exception, a Python trap, Hindi, two about a code file), through `karya` in a release DEV program, one model at a time. Seconds for the whole answer, median (slowest):

  | Model | Right | Seconds |
  |---|---|---|
  | `qwen/qwen4-35b-a3b` | 7 of 7 | 2.7 (5.4) |
  | `nvidia/nemotron-3.5-super-vl-120b-a12b` | 7 of 7 | 4.3 (6.4) |
  | `nvidia/nemotron-3-ultra-550b-a55b` | 7 of 7 | 5.0 (26.4) |
  | `nvidia/nemotron-3.5-lightning-30b-a3b` | 7 of 7 | 5.2 (9.0) |
  | `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` | 7 of 7 | 8.4 (20.1) |
  | `minimaxai/minimax-m3.1-flash`, `moonshotai/kimi-k3.1-pro`, `z-ai/glm-5.3-flash`, `nvidia/nemotron-3.5-bolt-e4b` | no answer | none within 180 to 240, in three questions each |

  One run each, so small differences in time mean little. For the first three silent ones a look at the connection showed the question going out and nothing coming back but the start of the connection, while Qwen answered through the same code. DeepSeek is not in NVIDIA's list of models. NVIDIA's page for Qwen says that it has no free endpoint, so it may stop: the app then says that the model is not there.
- **2026-12-19, in the window on the Mac:** Claude Haiku changed a file and ran a command, each after a yes in the window; Nemotron 3.5 Super then read the changed file in the same thread and answered in Hindi. Found on the way and fixed: CD-005, CD-006, CD-007.
- **2026-12-19, less asking:** "Ask first", "Allow file changes" and "Bypass" for one thread ([deciding](modes.md#deciding)). Known and open: when `karya` itself is killed from outside, the program that sends its question goes on for up to 15 minutes; Ctrl+C ends both.
- **2026-12-19, one entry in the system's key store** ([keys of models](encryption.md#keys-of-models)): the models' keys are encrypted with the ledger's key (CD-008).
- **2026-12-19, the window in front on the Windows test laptop** (1920 x 1080, scaling 125 %, dark, a DEV program cross-built on the Mac, which therefore has no icon): sharp text, comes to the front, folder dialog opens, closes with Esc and opens a folder; Hindi with conjuncts is drawn and edited right (typed by a program, not with a Hindi keyboard), one Backspace takes one whole letter, copy gives back the same text; size and place come back. Window there after 1.4 s at the very first start, 0.41 s at the next, then 0.27 to 0.35 s (5 starts). 63 MB at the first start, 33 MB at the next.
- **2026-12-19, one key on the Mac, live:** the DEV build took over the four model keys and removed the old entries; Nemotron 3.5 Super answered with the key from the new file. "Bypass" with Claude Haiku: one file change and one command without a question, and exactly the one line changed.
- **2026-12-19, the command and the link on the Mac**, with the app from the DEV disk image: `karya-dev` found by name on the `PATH` (a link in a test folder, made like the line in Settings) gives its version in 5 ms and an answer from Claude Haiku; a `karya-dev://` link opens the closed app with the right thread. After a restart "Bypass" is "Ask first" again.
- **2026-12-19, the installer on the Windows test laptop:** 26 of 26 checks of the DEV installer passed in one run (install, upgrade from 0.0.1 to 0.0.2, an older version refused, uninstall). Two runs before it did not count: one had a counting fault in the test script, one met the laptop maker's own updater at work (1618). Left for the released file: the installer from GitHub with its icon, and Windows' warning about an unknown maker.
- **2026-12-19, Plan, Spec, Build, Review** (owner's decision, `main` was open for this one change): all four ways are always offered, a plan can become a spec, and a locked spec is in the ledger and in `specs/<name>.md`. CD-010 went with it. No new crate.
- **2026-12-19, tested again on both computers** (DEV build of `c5de7cc`, installed from the image and the `.msi`): the self-test passed three times out of three on each. On the Windows test laptop the Hindi suggestions are at the cursor for the first word, after the box was emptied, after a change of keyboard, and in the search box. When the list opens upwards it covers the upper edge of the word, for later words too. Plan, spec, lock and build went through by clicks there, and beside a file of the same name the spec became `-2`. On the Mac, Claude Haiku planned, wrote the spec, and built it in a made-up folder in 42 s: one file changed, after asking, and all five checks of the spec passed. The programs are 0.3 % (Windows) and 0.9 % (Mac) larger. With the owner's word Windows is no longer a beta.
- **2026-12-19, the last three additions for 1.0.0** (owner's decision): a switch for each provider's own servers and connectors ([providers](providers.md#connectors)), a locked spec that can be updated in its file ([modes](modes.md#the-file-of-a-spec)), and 3, 5, 8 or 12 helpers at the same time ([helpers](workers.md)). No new crate.
- **2026-12-20, v1.1 so far** (not released): code search, less work behind another window, the profile and pinned notes, `mcp.toml` for Claude, Gemini and Codex, larger context. Models by API change files and run commands after a yes, start light helpers, share one connection and use the shared servers. Open: a real answer that uses a shared server, a real model by API that changes a file, Windows on the test laptop.
- **2026-12-20, the browser helper** ([design](karya-browser.md)): `tabs`, `read`, `click`, `fill` and `open` in tabs that the person gives, with a key for each call, the tab group, the bar with Stop, and the hand-over for signing in, codes, CAPTCHAs and paying; a DEV identity and a packing script. Tested in a real Chrome for Testing without a window on macOS and on Windows 11, and in the app's window: with Bypass too, each tool asks first. Open: Chrome's own question for a site, and the entry for Chrome on Windows. No new dependency.
- **2026-12-20, the extensions page** ([extensions](extensions.md)): browser, computer and voice are joined and share one page for Install, the switch, Update and Uninstall, fetched from the app's own signed release. Tested without a network, and with the really packed DEV archives on a Mac: installed, started and removed. Next: a DEV round with a real Chrome, the key for Chrome on Windows (the owner is asked), and dictation with a person's voice.
- **2026-12-29, 1.8.0 (not released): work goes on without the window** ([window](shell.md#behaviour), [updates](updates.md)): closing hides the app while something runs, an update waits for the last answer, Continue after a cut-off, and the computer stays awake. One program, no background service. Measured with a real window on macOS and Windows 11 ([self-test](self-test.md)). Found on the way: when Karya is the only open window of Windows, it stays "active" while minimised, so "in front" now also needs "visible"; before, no notice came then. After Neon's first review: the app never ends in front of the person or over a question about a provider or rules, CodeSweep and extension installs count as work, nothing begins while the app is replaced, and an answer cut off by Dock Quit or a restart has Continue. Next: Neon's second look, then the owner's yes for the release.
