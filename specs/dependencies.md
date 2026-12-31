---
type: Policy
title: Dependencies
description: Why each direct dependency is there, and the licence audit of shipped, build-only and test-only crates.
tags: [dependencies, cargo, npm, licence, policy]
---

# Dependencies

A dependency needs the owner's approval. Standard library and our own code come first.

| Direct dependency | Why |
|---|---|
| `gpui`, `gpui_platform` (Apache-2.0) | the window, text and GPU drawing; the crates on crates.io, none of the GPL editor crates of Zed |
| `rusqlite` with SQLite compiled in | the ledger and its full-text search, the same version on both systems |
| `chacha20poly1305` (MIT or Apache-2.0) | XChaCha20-Poly1305 for the [saved conversations](encryption.md); pure Rust, no OpenSSL. Without its default features: `alloc`, `getrandom`, `zeroize` |
| `zeroize` (MIT or Apache-2.0) | wipes the ledger's key and the keys of models from memory |
| `serde_json` | the language files, and what a provider's own program says |
| `serde`, `toml` | settings and provider descriptions |
| `unicode-segmentation` | akshar boundaries |
| `flate2` (`rust_backend` only, no C) | what tools were given and answered is compressed before it is encrypted ([ledger](ledger.md)); it was in the lock file already, through `png` |
| `tree-sitter`, `tree-sitter-language`, and the grammars for JavaScript, TypeScript, Python and PHP (MIT) | where a log goes; only in the [log helper](logs.md)'s own program |
| `ks-utility` (first-party, pinned to a tag) | atomic file writing, theme choice, self-test, shared texts and [updates](updates.md). Its feature `signed-update` brings `ed25519-dalek` 2.2.0 (BSD-3-Clause), verification only; in `package.json` the same tag gives the suite's check tools, which are never shipped |

**The key store needs no new crate.** On Windows gpui's own safe credential functions write to the Credential Manager, which Windows protects with DPAPI. On the Mac `ks-code-cli` uses `objc2-security` and `objc2-core-foundation` 0.3.2 (Zlib, Apache-2.0 or MIT) and, to start the new version standing still, `libc` 0.2 (MIT or Apache-2.0) directly, which gpui brings already: gpui cannot read an entry's note or make an entry anew ([why](encryption.md#without-a-question)). Looked at and not taken: `windows-dpapi` 0.2.0 (a direct DPAPI call, but one author and the old `winapi` 0.3) and `keyring` (the same Credential Manager, with more crates).

**No HTTP crate.** Update checks use the `curl` that is part of macOS and of Windows 10 1803 and later: the system's certificates and proxy settings, nothing more to ship or to keep up to date.

**What the encryption added,** 2026-12-17. New in `Cargo.lock`, four: `chacha20poly1305` 0.11.0, `aead` 0.6.1, `poly1305` 0.9.1, `universal-hash` 0.6.1. Already in the lock file for tests, builds or other systems, and now also in the app, twelve: `zeroize`, `chacha20`, `cipher`, `cpufeatures`, `crypto-common`, `hybrid-array`, `typenum`, `inout`, `block-buffer`, `ctutils`, `cmov`, `rand_core`.

## Licence audit

`node scripts/licences.mjs check` reads the licence of every crate from Cargo's own data, for Apple silicon and 64-bit Windows together, and fails on one that is not allowed. CI runs it. On 2026-12-17:

| Group | Crates | Not permissive |
|---|---|---|
| Shipped (324 with our own three; also counts macros, which only run while building) | 324 | `option-ext` 0.2.0, MPL-2.0 |
| Only for building | 21 | `cbindgen` 0.28.0, MPL-2.0 |
| Only for tests | 23 | none |

No crate is GPL, LGPL or AGPL, and none is without a stated licence. MPL-2.0 asks only that changes to its own files stay open; both crates are used unchanged, and they are allowed by name, so another MPL crate would fail the check. Where a crate offers a choice, the permissive licence is the one used.

The texts of the licences go with the app: `scripts/licences.mjs notices` writes `THIRD-PARTY-LICENSES.txt` into the macOS app and the Windows installer. 32 crates have no licence file of their own in the package; the list states their licence, and the same licence text is in the file from other crates, without their copyright line.

Without a crate, on purpose: the Windows icon and version resource (`build.rs` writes it), the macOS app folder and the icons (`scripts/make-icon.py`).
