---
okf_version: "0.2"
---

# Specifications

* [Progress](progress.md) - Current build status and next actions.
* [Issues](issues.md) - Issue ledger (CD-NNN).
* [D56 Spike: gpui + Devanagari](spike-gpui-devanagari.md) - Pre-scale verification of standalone Apache-2.0 `gpui` + Devanagari shaping, wrapping, cursor offsets, binary size, and Windows cross-check.
* [Thread ledger](ledger.md) - Events, views, versions, crash safety and search.
* [Encryption](encryption.md) - What is encrypted and what is not, the key, a lost key, moving a plain ledger, and the threat model.
* [Context compiler](context.md) - From a conversation to a request within a model's budget, also after a model switch.
* [Providers](providers.md) - Descriptions as data, the adapter interface, and the security rules a real provider has to keep.
* [Ways of working](modes.md) - Quick, Plan, Spec, Build and Review, locking a spec, and deciding about changes and commands.
* [Helpers](workers.md) - How a model gives tasks to other models, their copies of the project, and what the person decides.
* [Looking things up, notes and private threads](lookup.md) - The reading tools, project notes, private threads, and the notice before anything leaves the computer.
* [Extensions](extensions.md) - The page that installs, switches, updates and uninstalls the optional programs, what is checked, DEV builds, packing and releasing.
* [The log helper](logs.md) - The extension for debug logs, and how an extension stays out of the app.
* [The browser helper](karya-browser.md) - An optional Chrome extension with a program of its own: which tabs a model may read and use, what it never gets, and what the app has to do.
* [karya-voice](karya-voice.md) - The optional program for dictation without a network: engine, models and how fast they are, microphone, dictionary, and what is open.
* [The karya command](cli.md) - The same threads in a terminal, sharing them with the window, links, and installing it.
* [Changes and commands of models by API](cloud-tools.md) - What a model without its own program may do, what is refused, and how a command ends.
* [Servers for every model](servers.md) - The person's own MCP servers for all models, and the app's client.
* [Connected Computers](connected-computers.md) - Design: two computers share threads in the same network; pairing, sync, who may write, threats, and what is open.
* [Security review of Connected Computers](connected-computers-review.md) - What was chosen, where it is in the code, and what a reviewer must look at.
* [karya-computer](karya-computer.md) - The optional program that lets a model see and operate the apps a person granted: rules, what is built and proven, the trial and the permission on the Mac, what the app has to do, open questions.
* [Updates](updates.md) - Looking for a newer version, what is checked before it is installed, and "Report a problem".
* [Window](shell.md) - The gpui window, its keys, text field, settings and how it is tested without taking the screen.
* [Settings](settings.md) - The two panes, the six sections and what is in each, the narrow window, and the overview and pages of Extensions.
* [Files view](files.md) - The project's files in the sidebar, the preview, where git stands, and what is read when.
* [Self-test](self-test.md) - The built-in self-test of a DEV build, what it leaves unproven, and the proof that production has none.
* [Building and releasing](release.md) - CI, the macOS disk image, the Windows installer, the release workflow, and what of it has never run.
* [Dependencies](dependencies.md) - Why each direct dependency is there, and the licence audit of shipped, build-only and test-only crates.
* [Log](log.md) - Dated log of changes to the specifications.
