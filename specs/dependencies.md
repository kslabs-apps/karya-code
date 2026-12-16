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
| `serde`, `toml` | settings and provider descriptions |
| `unicode-segmentation` | akshar boundaries |
| `ks-utility` (first-party, pinned to a tag) | atomic file writing, theme choice, self-test; in `package.json` the same tag gives the suite's check tools, which are never shipped |

## Licence audit

`node scripts/licences.mjs check` reads the licence of every crate from Cargo's own data, for Apple silicon and 64-bit Windows together, and fails on one that is not allowed. CI runs it. On 2026-12-17:

| Group | Crates | Not permissive |
|---|---|---|
| Shipped (308 with our own three; also counts macros, which only run while building) | 308 | `option-ext` 0.2.0, MPL-2.0 |
| Only for building | 21 | `cbindgen` 0.28.0, MPL-2.0 |
| Only for tests | 26 | none |

No crate is GPL, LGPL or AGPL, and none is without a stated licence. MPL-2.0 asks only that changes to its own files stay open; both crates are used unchanged, and they are allowed by name, so another MPL crate would fail the check. Where a crate offers a choice, the permissive licence is the one used.

The texts of the licences go with the app: `scripts/licences.mjs notices` writes `THIRD-PARTY-LICENSES.txt` into the macOS app and the Windows installer. 32 crates have no licence file of their own in the package; the list states their licence, and the same licence text is in the file from other crates, without their copyright line.

Without a crate, on purpose: the Windows icon and version resource (`build.rs` writes it), the macOS app folder and the icons (`scripts/make-icon.py`).
