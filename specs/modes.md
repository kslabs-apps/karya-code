---
type: Specification
title: Ways of working
description: Quick, Plan, Build and Review, how a plan is approved and kept, and how a person decides about each change and command.
tags: [modes, plan, spec, review, permissions]
---

# Ways of working

Code: `Mode` in `crates/ks-code-core/src/ledger/event.rs`, the turn in `turn.rs`, the panel above the composer in `src/shell.rs` (`decision`).

| Mode | What the model does | May ask to change files and run commands |
|---|---|---|
| Quick | answers, or does a small job at once | yes |
| Plan | looks around and writes a plan | no |
| Build | does the work of the approved plan | yes |
| Review | another model checks the work | no |

The list under the composer offers Quick, Plan and, once a plan is approved, Build. The mode is stored with each turn (`turn-started`), so a thread goes on as it was left. Review is a button and never changes the mode or the model of the thread.

## The approved plan

When a Plan turn ends well, its last message is the plan. **Approve and build** writes that text to the ledger as `spec-frozen` and starts a Build turn. From then on it is never changed; a new plan has to be approved again. It stays in the encrypted ledger and is not written into the project's folder.

Build and Review get the plan word for word before the last question, whatever else of the thread has to be left out ([context](context.md)). So a model that did not write it, or a shorter one, builds the same thing.

## Review

**Review** asks the first model of another provider than the one that wrote the last answer. With one provider it is another model of the same one; with one model there is no button. The reviewer reads the files itself.

## Deciding

The provider's own program asks before each change of a file and each command that does more than read ([providers](providers.md)). Until the person decides, the turn waits, its thread has an orange dot in the list, and nothing else of the app is held up.

- The panel shows the whole command, or the file and what is taken out and put in. Signs that cannot be seen or that turn the order of a text around are written out (`\u{202e}`).
- **Allow**, **Don't allow**, and for a file **Allow all file changes in this answer**. The last one is the program's own setting for its session, which ends with the answer, and holds for the project's folder only. Commands are asked about every time.
- **Beforehand, for one thread** (the list beside the way of working): "Ask first" is what every thread starts with. "Allow file changes" allows those in the project's folder; commands still ask. "Bypass" allows everything, and its button has the warning colour. It is never saved: after a restart every thread asks again. Plan and Review still change nothing. A model of one's own has no such list, since it changes nothing. The `karya` command always asks.
- The panel never takes the focus. Enter in the composer decides nothing.
- What was not allowed is in the thread as "Not allowed by you", and the model is told so.
- Stop and closing the window end the program while it waits. Nothing is allowed by that.
