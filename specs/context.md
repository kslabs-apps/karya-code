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

## When it is too much

In this order, only as far as needed: long tool outputs, oldest first, keep their beginning and end (300 characters each); whole exchanges, oldest first, while the very first question, the task, stays; long outputs of the last exchange; the task is shortened, then left out; the older steps of the last answer. No cut is inside an akshar.

## Tokens are estimated

There is no tokenizer: one token for three ASCII characters, one for each other character, two for an emoji. The budget is the model's window without its longest answer and without a twentieth as reserve. A real provider's counts must be compared with this before its first release.

## Tests

A table of whole conversations with the exact result, and the rules above checked on 3000 random conversations with fixed seeds and four sizes of model.
