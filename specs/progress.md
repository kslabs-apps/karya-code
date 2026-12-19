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

**Not verified yet:** a real answer from Claude in the window (the adapter has had one, [providers](providers.md)). The app was never in front on a real screen, so the menu bar, the folder dialog, a real Hindi input method and VoiceOver are open.

## Next step

The DEV round on the Mac and the Windows test laptop with everything above; a real answer from Claude, Codex and Gemini; a real model by address, here and elsewhere; then the model roles.
