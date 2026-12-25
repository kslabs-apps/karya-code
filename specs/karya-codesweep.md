---
type: Specification
title: Karya CodeSweep
description: Optional code checking and safe formatting extension (`karya-codesweep`, crate `ks-code-codesweep`) for JS, TS, JSX, Python, and Rust.
tags: [extension, checks, format, security]
---

# Karya CodeSweep

Karya CodeSweep (`karya-codesweep`, crate `crates/ks-code-codesweep`) is an optional one-shot extension program that checks changed files (or a whole project) for unused code and common mistakes, and safely formats whitespace. It is not in `mcp.toml` and is not exposed as a model tool.

The display name constant lives in one place: `KARYA_CODESWEEP_NAME` in `crates/ks-code-codesweep/src/lib.rs`.

## Extension lifecycle

- Installed from Settings -> Extensions as `Kind::CodeSweep` on both macOS and Windows (`ON_THE_MAC`, `ON_WINDOWS` in `src/extensions.rs`).
- Verified on install with `karya-codesweep --check`, which prints `karya-codesweep <version>` and exits immediately.
- In `1.6.0`, Karya CodeSweep checks main-conversation answers only (checking helpers' worktree copies comes later).
- Unlike the other extensions, Karya CodeSweep turns **on at once** after a fresh install, with both **Check code** and **Format code** enabled (`[codesweep]` in `settings.toml`).
- When not installed, nothing runs and nothing is shown outside its card.
- Packed as `karya-codesweep[-dev]-v<version>-macos-arm64.tar` and `karya-codesweep[-dev]-v<version>-windows-x64.tar` by `scripts/pack-archives.mjs`.

## CLI protocol

Reads one JSON request on stdin, writes one JSON response on stdout, and exits immediately (nothing stays running):

- Request: `{ folder, files: [{ path, changed_lines? }], mode: "changed" | "whole_project", check, format, whole_file, rust_target_dir? }`
- Response: `{ formatted_files: [{ path, text, file_fingerprint }], findings: [...], external_formatter_detected, syntax_errors: [...], rust_warnings: [...] }`

## Checks

Using existing `tree-sitter` crates (`tree-sitter-javascript`, `tree-sitter-typescript`, `tree-sitter-python`) plus `toml` and Rust's own tools, with zero new third-party dependencies:

- Unused function: `"The function `{name}` is never used. Remove it, or call it."`
- Unused variable: ``"`{name}` gets a value, but nothing reads it."``
- Unused import: ``"`{name}` is imported, but not used."``
- `let` never reassigned (JS/TS): ``"`{name}` never changes. Use `const`."``
- `var` (JS/TS): `"Use `let` or `const` instead of `var`."`
- Unreachable code after `return`/`throw` (or Python `return`/`raise`): `"This line can never run."`
- Exported but unused across project (only when `mode == "whole_project"`): `"Nothing in this project uses `{name}`. If it is meant for others, leave it."`
- Syntax error: `"This file has a mistake near line {line}."` (skips formatting that file)
- JSON/JSONC: strict JSON everywhere except `tsconfig*.json`, `jsconfig.json`, `.vscode/*`, and `*.jsonc`, where comments and trailing commas are space-masked before validation; own duplicate-key scanner across all JSON files.
- TOML: syntax and duplicate-key checks plus whitespace-preserving formatting.
- Safe unused-code removal re-parses the result and rejects any edit that introduces a syntax error or a new undeclared name.

Skips `_`-prefixed names, function parameters, side-effect imports, decorated/dunder Python functions, `__all__`, `__init__.py`, and unused checks in files containing `eval`, `with`, or Python `import *`.

When Prettier, ESLint, or Biome config is detected in the project folder, Karya CodeSweep disables its own formatting (`external_formatter_detected: true`) while keeping checks running.

For Rust (`.rs`), `rustfmt` runs on changed lines using the edition from `Cargo.toml`, and `cargo check --message-format=json` runs only in `whole_project` mode (2-minute timeout, using an isolated `rust_target_dir` cache created only by `"Check the whole project"`) to surface unused warnings.

## Safe formatting

- JS/TS/JSX: indent by delimiter depth (respecting `.editorconfig` or file majority tabs/spaces, else 2 spaces), spaces around operators and after commas, no trailing spaces, max 1 blank line in a row, single trailing newline.
- Python: only the last 3 rules (indentation is preserved).
- JSON/JSONC, TOML, and light formatting (trailing spaces, blank lines, final newline) for other supported text files.
- Markdown: untouched.
- Never modifies strings, template literals, comments, regex literals, or JSX text.
- Formats only changed line ranges unless `whole_file` is true.
- **Safety guarantee:** before returning any formatted file, all whitespace is stripped from both original and formatted text. If any non-whitespace character differs, the edit is refused and the original text is kept.

## VS Code and Cursor (later)

`ks-code-codesweep` has no dependency on `ks-code-core` or `ks-code-cli` and contains no Karya paths, settings, or UI strings. Files and changed line ranges go in as JSON on stdin; structured findings (with 1-based `line`, 1-based UTF-16 `col`/`end_col`, UTF-8 byte `edit_span`, and `file_fingerprint`) and edits come out as JSON on stdout so a thin VS Code / Cursor `.vsix` wrapper can reuse the exact same binary later. VS Code's own API (`vscode.Position`) counts lines and columns from **0**, so the later VS Code wrapper converts (`line - 1`, `col - 1`). Nothing for VS Code or Cursor is built in 1.6.0.
