# Progress

- Initialized 2026-12-16 via `new-app.mjs` (`rust-native`, platforms: `macos, windows`).
- **2026-12-16 — D56 1-Day `gpui` + Devanagari Verification Spike (`GO`):**
  - Verified standalone Apache-2.0 `gpui = "0.3.0"` + `gpui_platform = "0.3.0"` (`font-kit`, `runtime_shaders`) + `gpui_platform_apple = "0.3.0"` on crates.io with zero GPL-3.0 Zed editor crates (582 resolved packages audited).
  - Created decoupled `crates/ks-code-core` (pure Rust + `unicode-segmentation`, zero `gpui` dep) and `src/` headless `--probe` / `--selftest` + `DESIGN.md` window spike.
  - Verified CoreText Devanagari shaping, conjunct ligatures (`क्ष`, `त्र`, `स्त`, `न्द`, `म्प्य`), matra reordering (`हिन्दी`, `क्षत्रिय`, `टिप्पणी`), wrapping (`LineWrapper`), and rasterization with 0 `.notdef` tofu glyphs; documented `LineLayout::closest_index_for_x` / `WrappedLineLayout` raw-glyph index quirk and verified `ks-code-core::snap_to_grapheme_boundary` mitigation.
  - Measured `6.4 MB` stripped release binary, `11.55–12.40 MB` headless footprint, `2s` incremental rebuild, and green `cargo check --target x86_64-pc-windows-gnu`. See [D56 Spike Report](spike-gpui-devanagari.md).

## Next step

1. Review [spike-gpui-devanagari.md](spike-gpui-devanagari.md) and flip `ks-code` from `"planned"` to `"active"` in root `KS-Suite/suite-registry.json` when ready to begin v0.1.
2. Run a Windows DirectWrite Devanagari `--probe` check on Windows (`windows-2025` / Windows test host) + test IME composition in `gpui` before starting the full `ropey` + `tree-sitter` editor.
3. Wire `ks-utility` (`signed-update` + `ks-selftest`) and replace `ks-suite-check.json` `"no-updater"` exception once `ks-utility` v0.32.0 tag is cut.
