---
type: Specification
title: Settings
description: The Settings page in two panes, its six sections and what is in each, the rule for a narrow window, the overview of Extensions with a page for each, and what it costs.
tags: [settings, window, extensions, accessibility, hindi]
---

# Settings

Code: `src/settings_view/` (a part of the [window](shell.md)). `nav.rs` knows no window: the sections, which is shown, the narrow rule and the pages of the extensions, with their tests. `mod.rs` draws the two panes; each section has its own file, and each page of an extension too.

## Layout

- **Two panes.** On the left a rail, 210 px wide (`RAIL_WIDTH`), with the title, a tab for each section and Back. On the right the section that is chosen, at most 560 px wide, and it alone scrolls.
- **One section at a time.** Only the section that is shown is drawn. Nothing of Settings is made at the app's start; the extensions on the disk are read when Settings open, as [before](extensions.md).
- **A narrow window** (narrower than 720 px, `NARROW_BELOW`, measured on the window) has a strip above the section instead of the rail: the title and Back in one line, the tabs below it, wrapping into a second line when they do not fit (Hindi names are longer). No tab is ever hidden behind a scroll.
- **The section chosen last** stays while the app runs, also when Settings close and open again; it is not stored. Settings open at General the first time. Project, chosen while no project is open any more, shows General.
- **Esc** still closes Settings from any section or page, and Cmd+, (Ctrl+, on Windows) opens them.
- **Accessibility.** The rail is a tab list (`settings.nav`), each section a tab that says whether it is chosen, the section a tab panel with its name. The text fields in the sections are the same fields as before, so a value set through accessibility is still taken ([CD-027](issues.md)).

## Sections

| Section | What is in it (all of it was on the long page before) |
|---|---|
| General | language, theme, the command for the terminal |
| Models & Agents | the person's own models, helpers (on, at the same time, asking first), about you (`profile.md`) |
| Connectors & Servers | each provider's own connectors, the servers for every model (`mcp.toml`) |
| Project | only while a project is open: its name and folder, and the notes of this project (pin, remove), or a line that there are none yet |
| Extensions | the overview, and the page of each extension |
| Updates & Support | version, automatic updates, Check for updates, Install, the rolled-back notice; report a problem |

Nothing was lost: every control, its id and its words are the ones the long page had, in one of these sections.

## Extensions

**Overview.** A grid of small cards, 250 px wide, two side by side in the section and one in a narrow window. Each has its name, a line of state (on, off, not installed, what is being done, or what went wrong), and its buttons: Install or Uninstall, its switch when it is installed, and **Configure →**. The order: log helper, dictation, browser helper, computer helper, Connected Computers. A program that this release does not offer and that is not on the disk has no card, as before.

**Pages.** Configure opens the page of that one, with **← All extensions** above it. Each page is one function in its own file, so that what an extension adds to its page stays in that file:

| Page | File | What is on it |
|---|---|---|
| Logs | `ext_logs.rs` | the log helper's switch, what it does, Uninstall or Install |
| Dictation | `ext_dictation.rs` | the card of dictation as before: language, speech model and its download, own words. A later version adds its own parts in a module beside it, called from `dictation_layout` |
| Browser | `ext_browser.rs` | the card as before, with the steps in Chrome |
| Computer | `ext_computer.rs` | the card as before: the apps, acting in them, the system's permission |
| Connected Computers | `ext_connected.rs` | its card (Install, Update, Uninstall, the switch), and below it, once installed, pairing and the paired computers (`connected_view.rs`, [Connected Computers](connected-computers.md)) |

The cards of the pages are drawn by the same code as before (`extension_card` in `extensions_view.rs`), and every button of the overview calls the same function as the one on the page. **Every extension is free**, and each can be installed and uninstalled; the log helper comes with the app and can be turned off, uninstalled and installed again.

## What it costs

- **Start:** nothing. Two small values in the window (the section and the page chosen); no file is read and nothing is drawn before Settings open.
- **Idle:** nothing. No timer and no polling; a download of an extension still shows its progress as before, only while it runs.
- **No new crate.**

## Texts

Every text is in `lang/en.json` and `lang/hi.json` (`settings.section.*`, `settings.extensions.*`, `settings.project.*`). In Hindi, permission is इजाज़त. The new texts name no other company's product.
