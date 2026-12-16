---
type: Specification
title: Providers
description: How a model provider is described (TOML) and spoken to (the adapter interface), the test provider of DEV builds, and the security rules for the first real provider.
tags: [providers, adapters, security, keys, network]
---

# Providers

**Today no build can reach a model.** There is no network code, no key handling and no real provider in the repository. A production build has an empty list of providers and says so.

## Description

A TOML file compiled into the app (`crates/ks-code-core/providers/`): `format`, `id`, `name`, and per model `id`, `name`, `context_window`, `max_output`, `tools`. Unknown fields are refused, so a file cannot bring an address or a key along. Numbers of a real model come from its provider's documentation, with the link in a comment.

## Interface

- `Adapter::ask(&Request) -> Answer` and `Answer::next() -> Option<Delta>` (`provider/mod.rs`). Both may wait and are called away from the window's thread. Dropping the answer stops it.
- An adapter gets the compiled request and nothing else of the ledger.
- `Turn` (`turn.rs`) writes what arrives to the ledger and says what to ask next. Tool calls are written down as "not run": no tool is run in this version.
- Errors have one of five words (`Problem`), for which the app has sentences in both languages, and a detail for a person.

## The test provider

`fake` answers by itself. It exists only in tests and with the Cargo feature `fake-provider`, which only the app's DEV feature turns on. `/tool`, `/fail` and `/long` at the start of a question try those cases.

## Rules for the first real provider (nothing of this is built)

1. **Keys** live only in the macOS login keychain or Windows' DPAPI. Never in the ledger, the settings, a description, an environment variable the app writes, a log, an error detail or a crash message. The type that holds one has no `Debug` or `Display` and is not given to the context compiler.
2. **Entering a key** is done by the person in the app; the field is masked and is not part of undo, the drafts or the accessibility value.
3. **Network:** HTTPS with certificate checks only, to the host that is fixed in the app for that provider. Plain HTTP only to this computer's loopback address, for local models. A redirect to another host is refused, so a key cannot follow it.
4. **What leaves the computer** is the compiled request of the thread the person sends, to the provider they chose, and only on sending. The app says so before the first message to a provider, and when the model is switched to a provider that has not seen the thread.
5. **Command-line harnesses** are started by their full path without a shell; the request goes through standard input, not the arguments, where other programs could read it.
6. **What comes back is data.** Tool calls are never run without the person's yes, and text in a tool result is never an instruction to the app.
7. A network or keychain crate needs the owner's approval first.
