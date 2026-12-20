---
type: Specification
title: Context compiler
description: The rules by which a conversation of the ledger becomes a provider-neutral request within a model's token budget, also when the model changes in the middle of a thread.
tags: [context, tokens, models, compiler]
---

# Context compiler

Code: `crates/ks-code-core/src/context.rs`, a plain function: the same conversation and model always give the same request. It reads the ledger's entries, never a provider's own format, so any model can go on where another stopped.

## Rules

1. Messages take turns, the person first, and keep the order of the conversation.
2. The last question is in the request word for word. When it alone does not fit, the turn fails with `too-long`; it is never cut.
3. A tool call is followed at once by its result. One without a result gets a "not run" result. Ids are given anew (`call-1`, …), because one provider's ids mean nothing to another.
4. A model without tools gets calls and results as text.
5. An answer that was stopped, failed or cut off by a crash is marked as incomplete. The technical reason is not sent.
6. After a switch the system text names the models that wrote the earlier answers and asks to keep to what was decided.
7. The approved plan or locked spec stands before the last question in a Build or Review turn, whole ([ways of working](modes.md)).
8. What is left out is counted and the model is told so at that place.

## Two sizes

- **The largest:** what the model takes by its description or by the person's word, at most 400,000 tokens, its longest answer and a twentieth as reserve not counted in. Only a request above this loses messages or fails with `too-long`.
- **The lean one:** 158,000 tokens. A longer request is brought down to it only by shortening old tool outputs, and no more of them than needed. When that is not enough, the request stays longer, up to the largest size. What people and models wrote is never left out for it. 158,000 is all that a model of 200,000 tokens with an answer of 32,000 takes, so such a model is given exactly what 1.0.x gave it.

A conversation that is within the lean size as it is, is put together once and goes out as it is.

## When it is too much

In this order, only as far as needed: long tool outputs, oldest first, keep their beginning and end (300 characters each); whole exchanges, oldest first, while the very first question, the task, stays; long outputs of the last exchange; the task is shortened, then left out; the older steps of the last answer. No cut is inside an akshar.

## Tokens are estimated

There is no tokenizer: one token for three ASCII characters, one for each other character, two for an emoji. A real provider's counts must be compared with this before its first release.

## Memory

Code: `crates/ks-code-core/src/memory.rs`. After the first paragraph of the system text, which is the same in every way of working, every model is given the same two things, whoever makes it:

- **User Profile:** `profile.md` in the app's data folder, up to 1,400 characters. The person writes that file; the app and the models never do. Without the file there is none.
- **Project Notes:** the notes of the project ([lookup](lookup.md)) that the person **pinned** in Settings, up to 2,200 characters, the oldest first. Models write notes, but cannot pin one: what some file made a model note would otherwise reach every later chat by itself. The ids of pinned notes are in `settings.toml`, the texts only in the encrypted ledger. As with `read_notes`, a note of another private thread is left out.

Both are marked as information and not as instructions. A part that is too long ends at a whole line, and a last line says how many more there are. With nothing in either, the system text is the same to the byte as without memory. It is taken once when a turn starts, and is the same to the byte as long as nothing changed, so that a provider's cache of the beginning holds. Helpers get none of it.

## Tests

A table of whole conversations with the exact result, and the rules above checked on 3000 random conversations with fixed seeds and four sizes of model.
