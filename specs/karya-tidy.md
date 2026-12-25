---
type: Specification
title: Karya Tidy
description: Optional code checking and safe formatting extension (`karya-tidy`, crate `ks-code-tidy`) for JS, TS, JSX, Python, and Rust.
tags: [extension, checks, format, security]
---

# Karya Tidy

Karya Tidy (`karya-tidy`, crate `crates/ks-code-tidy`) is an optional one-shot extension program that checks changed files (or a whole project) for unused code and common mistakes, and safely formats whitespace. It is not in `mcp.toml` and is not exposed as a model tool.

The display name constant lives in one place: `KARYA_TIDY_NAME` in `crates/ks-code-tidy/src/lib.rs`.

## Extension lifecycle

- Installed from Settings -> Extensions as `Kind::Tidy` on both macOS and Windows (`ON_THE_MAC`, `ON_WINDOWS` in `src/extensions.rs`).
- Verified on install with `karya-tidy --check`, which prints `karya-tidy <version>` and exits immediately.
- Unlike the other extensions, Karya Tidy turns **on at once** after a fresh install, with both **Check code** and **Format code** enabled (`[tidy]` in `settings.toml`).
- When not installed, nothing runs and nothing is shown outside its card.
- Packed as `karya-tidy[-dev]-v<version>-macos-arm64.tar` and `karya-tidy[-dev]-v<version>-windows-x64.tar` by `scripts/pack-archives.mjs`.

## CLI protocol

Reads one JSON request on stdin, writes one JSON response on stdout, and exits immediately (nothing stays running):

- Request: `{ folder, files: [{ path, changed_lines? }], mode: "changed" | "whole_project", check, format, whole_file }`
- Response: `{ formatted_files: [{ path, text }], findings: [...], external_formatter_detected, syntax_errors: [...], rust_warnings: [...] }`

## Checks

Using existing `tree-sitter` crates (`tree-sitter-javascript`, `tree-sitter-typescript`, `tree-sitter-python`) with zero new dependencies:

- Unused function: `"The function `{name}` is never used. Remove it, or call it."`
- Unused variable: ``"`{name}` gets a value, but nothing reads it."``
- Unused import: ``"`{name}` is imported, but not used."``
- `let` never reassigned (JS/TS): ``"`{name}` never changes. Use `const`."``
- `var` (JS/TS): `"Use `let` or `const` instead of `var`."`
- Unreachable code after `return`/`throw` (or Python `return`/`raise`): `"This line can never run."`
- Exported but unused across project (only when `mode == "whole_project"`): `"Nothing in this project uses `{name}`. If it is meant for others, leave it."`
- Syntax error: `"This file has a mistake near line {line}."` (skips formatting that file)

Skips `_`-prefixed names, function parameters, side-effect imports, decorated/dunder Python functions, `__all__`, `__init__.py`, and unused checks in files containing `eval`, `with`, or Python `import *`.

When Prettier, ESLint, or Biome config is detected in the project folder, Karya Tidy disables its own formatting (`external_formatter_detected: true`) while keeping checks running.

For Rust (`.rs`), `rustfmt` runs on changed files using the edition from `Cargo.toml`, and `cargo check --message-format=json` runs only in `whole_project` mode (2-minute timeout) to surface unused warnings.

## Safe formatting

- JS/TS/JSX: indent by delimiter depth (respecting `.editorconfig` or file majority tabs/spaces, else 2 spaces), spaces around operators and after commas, no trailing spaces, max 1 blank line in a row, single trailing newline.
- Python: only the last 3 rules (indentation is preserved).
- Markdown: untouched.
- Never modifies strings, template literals, comments, regex literals, or JSX text.
- Formats only changed line ranges unless `whole_file` is true.
- **Safety guarantee:** before returning any formatted file, all whitespace is stripped from both original and formatted text. If any non-whitespace character differs, the edit is refused and the original text is kept.
