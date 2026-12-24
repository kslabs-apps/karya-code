# Karya Code (`ks-code`)

Karya Code is an offline, privacy-first desktop AI coding workspace (`com.ks.code`, Class A, `rust-native`) for macOS and Windows built on standalone Apache-2.0 `gpui`.
Read `specs/index.md` first, then open only the spec page you need.

## Where Things Are

- `src/` — `gpui` desktop window, settings (`settings_view/`), views (`files_view.rs`, `models_view.rs`, `servers_view.rs`, `extensions_view.rs`, `connected_view.rs`, `logs_view.rs`), self-test (`selftest.rs`), and CLI glue (`cli.rs`).
- `crates/ks-code-core/` — pure Rust core (encrypted thread ledger, context compiler, providers, modes, workers, lookup, zero `gpui` dependency).
- `crates/ks-code-cli/` — the `karya` terminal command sharing the encrypted ledger with the window.
- `crates/ks-code-browser/`, `ks-code-computer/`, `ks-code-voice/` (+ `-wire`), `ks-code-connected/` (+ `-wire`), `ks-code-logs/` — optional extension binaries and thin wire crates.
- `extensions/`, `desktop/`, `lang/` (`en.json`, `hi.json`), `scripts/` (`prepush.sh`, `set-version.mjs`, `licences.mjs`, `pack-archives.mjs`), `tests/`.
- `specs/` — OKF v0.2 specs, `progress.md`, `issues.md` (prefix `CD`), and `log.md`.

## Commands

Wrap heavy Rust builds with `../scripts/quiet-build.sh` (16 GB RAM build lock):

- Suite check: `node node_modules/ks-utility/typescript/tools/suite-check.mjs .`
- Strings / JS tests / licences: `npm run test:lang && npm test && node scripts/licences.mjs check`
- Rust tests: `../scripts/quiet-build.sh cargo test --workspace --quiet`
- Rust tests (self-test): `../scripts/quiet-build.sh cargo test --workspace --quiet --features ks-selftest`
- Clippy: `../scripts/quiet-build.sh cargo clippy --workspace --all-targets --quiet -- -D warnings`
- Clippy (self-test): `../scripts/quiet-build.sh cargo clippy --workspace --all-targets --quiet --features ks-selftest -- -D warnings`
- Self-test binary: `../scripts/quiet-build.sh cargo build --features ks-selftest && node node_modules/ks-utility/typescript/tools/run-selftest.mjs target/debug/ks-code --app ks-code --required selftest-required.json`
- Pre-push gate: `scripts/prepush.sh` (uses `scripts/prepush.config.sh`).

## Rules Broken Most Often

1. **Author & zero AI attribution (D60):** Commit with the git name that is already set, with no Co-authored-by or AI attribution lines.
2. **Encryption & secret safety:** Keep the ledger encrypted under the single Keychain/Credential Manager key (`models`' keys sealed with it, never separate Keychain entries — CD-008). Reading tools (`read_lines`, `read_index`, `read_section`) must refuse git-ignored files and `.env`/key files (CD-018).
3. **Wire crate separation & workspace versions:** The app may depend on `*-wire` crates only — never on extension engine crates like `ks-code-voice` (CD-120). Any new workspace crate must be added to `CRATES` in `scripts/set-version.mjs` (CD-161).
4. **User-facing text & Hindi parity:** Every UI string must exist in both `lang/en.json` and `lang/hi.json`; Hindi uses `इजाज़त` and no company names in app texts (CD-162). Avoid duplicate accessibility IDs.
5. **DEV-only self-test & consent gates:** Keep `ks-selftest` / `dev` strictly out of production binaries (`scripts/check-production.mjs`). Helper binaries (`karya-browser`, `karya-computer`) must be matched case-insensitively with or without `.exe` (CD-023) and require the person's explicit yes in the window (CD-021, CD-028).
6. **Testing & round limit (D80):** Every bug found in real use or testing gets a small, fast test that shows it, then the fix. The test stays in the suite for good. If it can't be automated, add a short check to the device round. A test round, and the whole suite, takes 20 minutes at most.
