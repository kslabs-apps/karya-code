---
type: Report
title: "D56 Spike: gpui + Devanagari"
description: Pre-scale verification of standalone Apache-2.0 gpui with Devanagari shaping, wrapping, cursor offsets, binary size, and Windows cross-check.
tags: [spike, gpui, devanagari, hindi]
---

# D56 Spike: Standalone `gpui` + Devanagari Shaping Verification

- **Date:** 2026-12-16
- **Decision / Scope:** D56 1-day pre-scale verification gate before v0.1 UI work
- **Stack Tested:** `gpui = "0.3.0"`, `gpui_platform = "0.3.0"` (`features = ["font-kit", "runtime_shaders"]`), `gpui_platform_apple = "0.3.0"` (macOS CoreText/CoreGraphics), `ks-code-core` (pure Rust + `unicode-segmentation = "1.10"`)
- **Result:** **GO (Conditional — Mitigated via `ks-code-core` grapheme cursor/hit-test adapter)**

---

## 1. Crate Availability & License Safety

- `gpui = "0.3.0"`, `gpui_platform = "0.3.0"`, and `gpui-component = "1.0.0"` are published directly on crates.io under **`Apache-2.0`** (`https://github.com/zed-industries/gpui` and `https://github.com/longbridge/gpui-kit`).
- Resolved dependency audit (`cargo metadata`, 582 packages in `Cargo.lock`):
  - **Zero GPL-3.0 Zed editor crates** (`zed`, `editor`, `workspace`, etc. are not depended on).
  - All 18 `gpui*` crates are `Apache-2.0`; `zed-font-kit = "0.3.0"` is `MIT OR Apache-2.0`; `zed-scap = "0.3.0"` is `MIT`.
  - The only GPL/LGPL-mentioning transitive crates are permissive OR-dual licenses (`r-efi` `MIT OR Apache-2.0 OR LGPL-2.1-or-later`, `self_cell` `Apache-2.0 OR GPL-2.0-only`), keeping `ks-code`'s `MIT` license clean.

### Build Feature Gotchas Found on macOS

1. **`runtime_shaders` required without full Xcode:** Without `runtime_shaders`, `gpui_platform_apple/build.rs` invokes `xcrun metal` and fails on CommandLineTools-only Macs (`unable to find utility "metal"`). Enabling `gpui_platform` feature `runtime_shaders` compiles Metal shaders at runtime and builds cleanly with CommandLineTools.
2. **`font-kit` is opt-in on `gpui_platform`:** `gpui_platform::default` omits `font-kit`, silently falling back to `NoopTextSystem` (`font_count = 0`, fixed `0.6 * size` dummy advances). Enabling `features = ["font-kit", "runtime_shaders"]` restores real CoreText shaping (`232` system fonts, accurate metrics).

---

## 2. Empirical Devanagari Shaping, Wrapping & Cursor Findings (macOS CoreText)

The spike's code is now `tests/hindi_shaping.rs`; the commands below no longer exist.

Verified via headless `--probe` (`AppleTextSystem` + `gpui::TextSystem` + `WindowTextSystem`) and `--selftest` (`gpui_platform::headless()`):

| Case | Scalars | Graphemes | Shaped Glyphs | `.notdef` (Tofu) | Reordered Indices | Non-blank Rasterized |
|---|---:|---:|---:|---:|---|---|
| `हिन्दी` | 6 | 2 | 4 | 0 | Yes (`[3, 0, 6, 15]`) | 4 / 4 |
| `क्षत्रिय` | 8 | 3 | 4 | 0 | Yes (`[0, 18, 9, 21]`) | 4 / 4 |
| `नमस्ते` | 6 | 3 | 4 | 0 | No (`[0, 3, 6, 15]`) | 4 / 4 |
| `कम्प्यूटर` | 9 | 4 | 6 | 0 | No (`[0, 3, 9, 18, 21, 24]`) | 6 / 6 |
| `// हिन्दी टिप्पणी: let x = "क्ष";` | 33 | 23 | 27 | 0 | Yes (`[.., 6, 3, .., 25, 22, ..]`) | 21 / 27 (spaces uninked) |
| `फ़ाइल खोलें — Workspace Worktree (2 items)` | 42 | 37 | 40 | 0 | No | 34 / 40 (spaces uninked) |

### What Works Out of the Box
- **Zero tofu / missing glyphs:** All 6 probe cases resolved system Devanagari fallback fonts (`22` Devanagari families discovered on macOS, including `Kohinoor Devanagari`, `Devanagari Sangam MN`, `ITF Devanagari`, `Tiro Devanagari Hindi`) with `0` `.notdef` (`GlyphId(0)`) glyphs.
- **Conjunct ligatures & half-forms:** CoreText collapses `क्ष` + `त्र` (`क्षत्रिय`: 8 scalars → 4 glyphs) and `म्प्य` (`कम्प्यूटर`: 9 scalars → 6 glyphs), and reorders left-side `ि` matras cleanly (`हि` → `[3, 0]`, `त्रि` → `[18, 9]`, `टि` → `[25, 22]`).
- **Monotonic `x_for_index` & `LineWrapper` grapheme safety:** `LineLayout::x_for_index` across grapheme boundaries is monotonically non-decreasing across all cases, and `TextSystem::line_wrapper().wrap_line(...)` wraps strictly on extended grapheme cluster boundaries.
- **Line height (`DESIGN.md` §5):** `ks_code_core::recommended_line_height` enforces `1.55` for Devanagari body/editor text and `>= 1.30` for compact controls so top matras (`ि`, `ी`, `ं`, `े`) and subscript `ु`/`ू`/`्र` do not clip.

### `gpui 0.3.0` Quirks Exposed (Must Be Guarded in Editor Code)
1. **`LineLayout::closest_index_for_x` snaps to raw `glyph.index`, not grapheme clusters:**
   - When a left-side `ि` matra reorders before its base consonant (`क्षत्रिय` byte `9` → `x = 11.98px` → `closest_index_for_x` returns `18`; `// हिन्दी टिप्पणी...` byte `3` → `6`, byte `22` → `25`), or at trailing vowel signs (`नमस्ते` end `18` → `15`; `कम्प्यूटर` byte `21` → `18`), raw `gpui` hit-testing lands mid-grapheme.
   - **Mitigation:** `ks-code-core` provides `grapheme_boundary_offsets`, `next_grapheme_offset`, `prev_grapheme_offset`, and `snap_to_grapheme_boundary` so editor cursor movement, click hit-testing, and deletion never split an akshar. (End-of-line clicks `x >= width - eps` map directly to `line.len()` before snapping.)
2. **`WrappedLineLayout::wrap_boundaries` records visually-first reordered glyph's `index`:**
   - In `// हिन्दी टिप्पणी: let x = "क्ष";` wrapped at `120px`, `shape_text` visually breaks cleanly before `टिप्पणी`, but the `WrapBoundary` glyph (`ि`) carries `glyph.index = 25` instead of cluster start `22`. Editor soft-wrap index mapping must snap through `snap_to_grapheme_boundary`.
3. **`LineWrapper` char-width estimation overestimates conjunct width:**
   - `gpui`'s `LineWrapper` sums single-character widths rather than shaped conjunct widths, causing conservative (slightly early) soft wraps on dense Devanagari text. Acceptable for UI/labels; custom editor soft-wrap in v0.2+ can use `ShapedLine` cluster widths if needed.

---

## 3. Performance, Binary Size & Cross-Platform Measurements

- **Compile times (Apple Silicon M-series host, `sccache`, `jobs = 4`):**
  - Cold `cargo test --workspace` (first compile of ~580 crates): ~50–55s (dominated by first-time crate compilation; `48s` reached `ks-code` before `runtime_shaders` fix, `+5s` final crates).
  - Release build (`cargo build --release`, `opt-level = 3`, `lto = "thin"`, `strip = "symbols"`): **92s** cold (`12s` after manifest feature tweak with warm `sccache`).
  - Incremental rebuild (`touch src/spike.rs` → `cargo build`): **2s** (`cargo` build step).
  - `cargo clippy --all-targets -- -D warnings`: **2s** (`0` warnings).
- **Binary size:** `target/release/ks-code` = **6.4 MB** (`6,691,920` bytes stripped).
- **Memory & shaping speed (`/usr/bin/time -l`):**
  - `--probe` (shaping + rasterizing all 6 D56 cases): **51.25 ms**, peak memory footprint **11.55 MB** (`20.66 MB` max RSS).
  - `--selftest` (`gpui_platform::headless()` with 232 CoreText fonts): **0.55 s**, peak memory footprint **12.40 MB** (`35.77 MB` max RSS).
- **Windows cross-check (`cargo check --target x86_64-pc-windows-gnu`):**
  - **Passed (`EXIT 0`, 53s cold / <1s warm).** `gpui_platform_windows 0.3.0` resolves against `windows 0.62` (`Win32_Graphics_DirectWrite`) and `gpui_renderer_d3d11 0.3.0` (`d3d11` default renderer; `gpui_renderer_wgpu` also available on `gpui_platform`).
  - **Windows runtime note:** Actual Windows 11 DirectWrite Devanagari rendering (`Nirmala UI` / `Mangal` fallback, D3D11/wgpu swapchain, and Hindi IME composition) is **NOT yet runtime-verified** on a Windows machine and must be validated in CI (`windows-2025`) / Windows hands-on pass during v0.1.

---

## 4. Recommendation: **GO (`gpui` + `ks-code-core`)** vs Fallback

### Verdict: **GO with `gpui 0.3.0` + `gpui_platform 0.3.0` (`font-kit`, `runtime_shaders`)**

- **Why Go:**
  1. **Zero GPL risk & tiny footprint:** Pure `Apache-2.0` / `MIT`, `6.4 MB` stripped binary, `~12 MB` headless footprint, `2s` incremental rebuilds.
  2. **Clean Devanagari rendering:** CoreText shapes conjuncts (`क्ष`, `त्र`, `स्त`, `न्द`, `म्प्य`) and reordered matras (`हि`, `त्रि`, `टि`) with zero tofu and full rasterization.
  3. **Decoupled architecture holds:** `crates/ks-code-core` has zero `gpui` dependency and already provides the grapheme-cluster cursor/hit-test guard needed to bypass `gpui::LineLayout`'s raw-glyph hit-test quirk.
- **v0.1 Gates Before Scaling Beyond v0.1:**
  1. Build the v0.1 custom editor buffer on `ropey` + `ks-code-core` grapheme boundary snapping (and end-of-line hit-test clamp) rather than trusting `LineLayout::closest_index_for_x` raw byte offsets.
  2. Run a real Windows DirectWrite Devanagari probe (`ks-code --probe` + `ks-code --selftest`) on Windows (`windows-2025` / Windows test host) once v0.1 windowing lands.
  3. Evaluate `gpui-component = "1.0.0"` (`Apache-2.0`) on `DESIGN.md` §3 tokens with `line_height >= 1.30–1.55` for Devanagari controls.
- **Fallback Trigger (Switch to Tauri + WebView/CodeMirror 6):**
  - Only trigger fallback if Windows DirectWrite fails Devanagari shaping/IME composition during v0.1 Windows verification OR if IME preedit (`NSTextInputClient` / TSF) proves unstable in `gpui 0.3.0`. Because `ks-code-core` is frontend-agnostic, swapping the shell later preserves all core logic.
