---
type: Log
title: Log
description: Dated log of changes to Karya Code (ks-code) specifications.
tags: [log, changelog]
---

# 2026-12-16

* **Initialization**: Scaffolded `ks-code` with OKF v0.2 specs, 5 platform folders, and suite conformance stubs.
* **D56 Spike (`gpui` + Devanagari)**: Verified standalone Apache-2.0 `gpui 0.3.0` + `gpui_platform 0.3.0` (`font-kit`, `runtime_shaders`), decoupled `crates/ks-code-core` skeleton, macOS CoreText Devanagari shaping/wrapping/rasterization, `x86_64-pc-windows-gnu` check, and documented conditional **GO** verdict in `specs/spike-gpui-devanagari.md`.

# 2026-12-19

* **Connectors**: the person's own servers in each provider's program, off until they are turned on ([providers](providers.md#connectors)).
* **A living spec**: a locked spec can be updated in its file after a look at the changes, and Build keeps it true ([modes](modes.md#from-a-plan-to-a-build)).
* **Gemini**: through the person's own Antigravity program, with rules that the app sets and checks ([providers](providers.md#gemini-through-antigravity)).
* **Files view**: the project's files, a preview and where git stands ([files](files.md)).
* **Shared ledger**: ownership with a fencing number, reading along, take-over ([ledger](ledger.md)).
* **Updates** and "Report a problem" ([updates](updates.md)).
* **Claude**: the first real provider, through the person's own program ([providers](providers.md)).
* **Spec mode**: a contract to test between Plan and Build, locked into the ledger and `specs/<name>.md` by the app itself ([modes](modes.md#from-a-plan-to-a-build)).
* **Ways of working**: Quick, Plan, Build, Review, the approved plan and the person's decisions ([modes](modes.md)).
* **The `karya` command**: the same threads in a terminal, window and command on one ledger, links to a thread ([command](cli.md)).
* **Helpers**: a model gives tasks to others, through the app's own tools in the program's stream ([helpers](workers.md)).
* **Reading tools, notes, private threads** and the notice before anything leaves the computer ([lookup](lookup.md)).
* **The log helper**, the first extension ([logs](logs.md)).
* **Models of one's own**: OpenAI's, Anthropic's and Google's ways of speaking, to an address the person gives ([providers](providers.md#models-of-ones-own)).
