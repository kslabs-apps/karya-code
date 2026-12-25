---
type: Specification
title: Ways of working
description: Quick, Plan, Spec, Build and Review, how a spec is locked and where it is kept, and how a person decides about each change and command.
tags: [modes, plan, spec, review, permissions]
---

# Ways of working

Code: `Mode` in `crates/ks-code-core/src/ledger/event.rs`, the turn in `turn.rs`, the file of a spec in `spec_file.rs`, the panel above the composer in `src/shell.rs` (`decision`).

| Mode | What the model does | May ask to change files and run commands |
|---|---|---|
| Quick | answers, or does a small job at once | yes |
| Plan | looks around and writes a plan | no |
| Spec | looks around and writes a contract that can be tested: files and interfaces, edge cases, the check of each requirement | no |
| Build | does the work of the locked spec, or of the message when nothing is locked | yes |
| Review | another model checks the work against the locked spec | no |

The list under the composer always offers Quick, Plan, Spec and Build, each with a line that says what it is for. The mode is stored with each turn (`turn-started`), so a thread goes on as it was left. Review is a button and never changes the mode or the model of the thread.

## From a plan to a build

The text that counts is always the last message of a turn that ended well.

- **After a Plan turn:** **Approve & build** is the short way: the plan goes to the ledger as `spec-frozen` and a Build turn starts. **Generate spec** starts a Spec turn that turns the plan into a spec.
- **After a Spec turn:** the panel names the file, and **Lock spec & build** or **Lock spec** locks it. A message instead asks for changes, and the next spec takes its place.
- **After a Spec turn in a thread that already has a locked file**, also after a Review: **Update spec** shows line by line what changes in that file. Only then it can be written, with or without a build. **Lock new spec** gives the new one a file of its own.

What was locked stays in the ledger word for word; a new plan or spec has to be approved, locked or updated by the person. Build and Review get the spec whole before the last question, whatever else of the thread has to be left out ([context](context.md)). So a model that did not write it, or a shorter one, builds the same thing.

**The file lives on.** The file is the source of truth: Spec, Build and Review get it as it is now, also when the person or a model has changed it since. A Build turn is told to change the file together with the work whenever the work intentionally leaves the spec; like every change, that asks. When the file is gone, or is a link, the text in the ledger counts.

## The file of a spec

Karya Code itself writes `<project>/specs/<name>.md` when the person locks or updates the spec. It holds `type: Specification`, `status: locked`, the day, and the text. The ledger keeps the same text and the file's place. A plan that is approved at once gets no file, and a thread without a folder has its spec in the ledger only.

- **Name:** from the first heading, else the thread's title, else `spec`: only `a-z`, `0-9` and single hyphens, at most 60 signs, and none of the names that Windows keeps for devices.
- **Never over another file:** a name that is there, also as a link to nothing, gets `-2`, `-3`. Two apps at once get two names.
- **An update** (`spec_file::update`) keeps the lines at the top of the file, the person's own too, and adds `updated:` with the day. It writes only over a regular file directly in `specs` whose name is one that the app gives, never through a link, and never makes a file that was deleted. When the file is another one than the person saw, nothing is written.
- **Never outside the project:** `specs` has to be a real folder directly in the project. When it is a link or a file, nothing is locked and the app says why.
- **Whole or not at all:** written beside its place and then renamed. If the file or the ledger cannot be written, neither is kept.

## Review

**Review** asks a model of another provider than the one that wrote the last answer: the last one that spoke in the conversation, such as the one that planned, else the first there is. With one provider it is another model of the same one; with one model there is no button. The reviewer reads the files itself, and says which requirements of the locked spec are not met. There is no button while a plan or a spec waits.

## Deciding

The provider's own program asks before each change of a file and each command that does more than read ([providers](providers.md)). For a model by API the app itself does the work and asks the same question ([changes and commands](cloud-tools.md)). Until the person decides, the turn waits, its thread has an orange dot in the list, and nothing else of the app is held up.

- The panel shows the whole command, or the file and what is taken out and put in. Signs that cannot be seen or that turn the order of a text around are written out (`\u{202e}`).
- **Allow**, **Don't allow**, and for a file **Allow all file changes in this answer**. The last one is the program's own setting for its session, which ends with the answer, and holds for the project's folder only. Commands are asked about every time.
- **Beforehand, for one thread** (the list beside the way of working): "Ask first" is what every thread starts with. "Allow file changes" allows those in the project's folder (disabled when an `"Only read"` folder lies inside it); commands still ask. Exact commands can also be saved with **"Always allow this command"** in the project's sealed file (never guarded commands, connectors, or from terminal/phone). **"Bypass"** (D102, confirmed in a dialog first, amber `"Bypass on"` button beside the message box) allows commands, file changes, strong helpers, guarded commands, connectors, and browser/computer helpers (still through the window's `approver`); `"Only read"` folders are still refused, and `ask_person` choices and plan/spec approvals still wait. Bypass belongs to the chat (see [connected-computers.md](connected-computers.md) for later remote commands). It is never saved: after a restart every thread asks again. Turning Bypass off takes effect from the next call and retracts unused approvals.
- The panel never takes the focus. Enter in the composer decides nothing.
- What was not allowed is in the thread as "Not allowed by you", and the model is told so.
- Stop and closing the window end the program while it waits. Nothing is allowed by that.
