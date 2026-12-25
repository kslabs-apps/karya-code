---
type: Specification
title: Providers
description: How a model provider is described (TOML) and spoken to (the adapter interface), the test provider of DEV builds, and the security rules for the first real provider.
tags: [providers, adapters, security, keys, network]
---

# Providers

**Two ways to a real model:** a company's own program that the person installed and signed in to (Claude and Gemini; Codex in DEV builds), and models that the person adds with an address and, where needed, a key. The first kind keeps its sign-in to itself; for the second the app sends the requests. The test provider is only in tests and DEV builds.

## Description

A TOML file compiled into the app (`crates/ks-code-core/providers/`): `format`, `id`, `name`, and per model `id`, `name`, `context_window`, `max_output`, `tools`. Unknown fields are refused, so a file cannot bring an address or a key along. Numbers of a real model come from its provider's documentation, with the link in a comment.

## Interface

- `Adapter::ask(&Request) -> Answer` and `Answer::next() -> Option<Delta>` (`provider/mod.rs`). Both may wait and are called away from the window's thread. Dropping the answer stops it.
- An adapter gets the compiled request and nothing else of the ledger.
- `Turn` (`turn.rs`) writes what arrives to the ledger and says what to ask next. A call that an adapter only reports (`ToolCall`) is written down as "not run".
- A provider's own program runs its tools itself: `ToolStarted` and `ToolEnded` are written down with the result. A call that never ended is written down as failed when the turn ends.
- `Answer::stopper` ends an answer from another thread. Stop and closing the window drop it, so a program that is silent ends at once too.
- `Ask::also` names the other files of a change. Whoever allows a change for the person, as the app does for helpers, checks every file.
- `Delta::Asks` is a question of that program to the person, and `Answer::replier` takes the reply. Nothing is read meanwhile: the window waits for the person, not a thread.
- Errors have one of nine words (`Problem`), for which the app has sentences in both languages, and a detail for a person.

## The test provider

`fake` answers by itself. It exists only in tests and with the Cargo feature `fake-provider`, which only the app's DEV feature turns on. `/tool`, `/fail` and `/long` at the start of a question try those cases.

## Claude

Code: `provider/claude.rs`, and `provider/program.rs` for any provider's own program. The person installs Claude Code and signs in to it themselves; the app never offers the sign-in, sees a token, or changes the program.

- **Found** by its full path: the absolute folders of `PATH`, `~/.local/bin`, `~/.claude/local`, and on macOS the two Homebrew folders. Only `claude.exe` on Windows, never a `.cmd`. Looked for at every question, so nothing starts with the app.
- **Started** without a shell in the project's folder, in `--print` mode with JSON lines. The conversation goes through the input; the arguments hold only the app's own words, where other programs could read them.
- **Asks before it changes something.** `--restricted`, `--strict-mcp-config` and `--permission-mode manual`: no MCP server, and no settings, hooks or stored permissions of a person or project. In Quick and Build it also has `Edit`, `Write` and `Bash`; the program then sends a `control_request` (`can_use_tool`) before each change, its input stays open, and the person's reply goes back as `control_response` ([ways of working](modes.md)). In Plan and Review it has only `Read`, `Glob` and `Grep` and nobody is asked (`--permission-prompts none`). Without a project folder it has no tools. [Connectors](#connectors) change the part about servers.
- **Keeps nothing** (`--no-session-persistence`): the ledger is the only place a conversation is saved, so a thread can go on with another model. Each question sends the compiled conversation again.
- **Ends** with everything it started: its own process group on macOS, `taskkill /T` on Windows. If the app itself is killed, macOS leaves the program to finish its answer; a Windows job object is still to come.
- **Says what is wrong:** not installed, signed out, limit reached and refused each have a sentence.

Tested with programs of our own that stand for it, and with what version 2.1.332 really says when it is signed out. The questions and replies were tested with the real program and a server on the same computer that plays the model (`the_real_program_asks_before_it_changes_something`). **A real answer** (Claude Haiku, 2026-12-19, through the adapter, not in the window): plain text; a file after a yes; a command refused after a no; and nothing changed, nothing asked, when it may not change anything. To repeat: `the_real_claude_answers`, which uses the sign-in of the person who runs it.

## Codex

Code: `provider/codex.rs`, tests `provider/codex_tests.rs`. The person installs OpenAI's Codex and signs in to it themselves. The app starts `codex app-server` and speaks its [protocol](https://developers.openai.com/codex/app-server): JSON, one message per line. The field names are those of the [published types](https://github.com/openai/codex/tree/rust-v0.179.0/codex-rs/app-server-protocol/schema/typescript/v2) of version 0.179.0.

- **Only in DEV builds** (feature `codex`) until a real answer has been tried.
- **Its own profile**, `codex` in the app's data folder, by `CODEX_HOME`. In the person's own profile, a command that they once allowed for good runs without a question and outside the sandbox, and `app-server` has no switch against that. The price is one sign-in for this profile: the app shows the command (`CODEX_HOME='…' codex login`, and on Windows the same for PowerShell) and the person runs it. The app writes the profile's settings before each start (`providers/codex-profile.toml`): no other tools, hooks, plugins, skills, memories, helpers of its own, web search, analytics or history, and no endless retries without a network. Each thread names the project as untrusted, so that the project's own `.codex` does not count. The app deletes `rules` in the profile, where a command that was allowed for good would be. It never opens the sign-in beside them, which Codex keeps in the Keychain or Credential Manager where it can.
- **Asks before it changes something.** The sandbox is `read-only` without a network. In Quick and Build what does not fit in is asked (`on-request`), in Plan, Spec and Review it is refused (`never`). `approvalsReviewer` is `user`: otherwise another model may decide. The app reads in the program's answer that it keeps these limits, and asks nothing when it does not.
- **A yes is for one time.** `acceptForSession` and the rules that the program offers to remember are never chosen. Refused without asking the person: a change whose files are not known, writing into a program that already runs, the network, more rights, and whatever this version of the app does not know.
- **The app's own tools** are its `dynamicTools`. These, and a thread without a folder (`environments: []`), are parts of the protocol that OpenAI calls experimental.
- **Keeps nothing** (`ephemeral`), as with Claude.
- **Found** as Claude is, also as the program inside the npm package, since npm itself only puts a script in the folder.
- **Stop** asks the program to end before it kills it: Codex puts every command in a process group of its own, and only it can end them. It needs about 0.02 seconds and gets 0.5. A program that is killed from outside, or that hangs, can leave an approved command running.
- **Proven with the real program** (0.179.0 on a Mac, 2026-12-19, with a server on the same computer that plays the model, without a sign-in): reading runs without a question; writing, the network and changes of files do not run without a yes; a no changes nothing; in Plan nothing changes and nothing is asked; a project's own `.codex` settings and rules do not count, and it does not become trusted in the profile; writing into a running program is refused; without a folder there are no commands; the app's own tools work; Stop ends running commands; the profile holds no text of the conversation. To repeat: `the_real_program_keeps_the_limits` with `KS_CODE_CODEX_PROGRAM`.
- **Newer models** (tried: GPT-6 Luna, GPT-6.2 Sol, GPT-6.3 Astra) write scripts that call the same tools. The same limits hold for them, each of several commands at once is asked, and Stop also ends a script that never ends. For these models Codex needs a second program beside it, `codex-code-mode-host`, which its full package brings and the single download does not: without it nothing unsafe happens, but no tool works.
- **Not proven:** a real answer, the sign-in, and Windows with and without Codex's own sandbox (without one, every command is asked, and in Plan, Spec, Review and for helpers that only read, none runs).
- **A known limit:** commands that only read run without a question, and can read outside the project's folder.

## Gemini, through Antigravity

Code: `provider/gemini.rs`. The person installs Google's Antigravity program (`agy`, 1.6.1 or newer) and signs in to it themselves; the app needs no sign-in of its own. It starts `agy acp --process-per-session --disable-telemetry` and speaks the [Agent Client Protocol](https://agentclientprotocol.com/protocol/initialization), version 1. There is one entry, "Antigravity: Gemini": the model is the program's own choice, Gemini Neon (High) on 2026-12-19.

- **No answer without its word that it asks.** The program also has modes that change files and run commands by themselves (`auto`, `accept-edits`). The app sets `default` in every mode of its own and reads back what the program says. When it offers no such setting, refuses it or says anything else, the question is not asked at all; when it leaves that mode later, the answer ends.
- **Rules of the app besides.** Each answer has a profile of its own with a `settings.json`: in Quick and Build writing, commands and the network are `ask`, in Plan, Spec and Review `deny`. The tools of servers are `ask` when the person turned [connectors](#connectors) on, else `deny`, in every way of working. These rules also hold for helpers that the program starts. In Plan, Spec and Review every question of the program is refused as well, without asking the person. Only `allow_once` and `reject_once` are ever chosen: the program would remember the others.
- **It does not stand in the project.** There it would run the commands of the project's own `.agents/hooks.json` and `.agents/mcp_config.json` without any question, also in `default`: seen with 1.6.1. It stands in an empty folder, may read the project by a rule, and is told the project's path and files. So the project's `AGENTS.md` and `GEMINI.md` are not loaded by themselves; the model can read them.
- **The profile** is a folder in `antigravity` in the app's data folder, given by `--gemini-dir` (`GEMINI_HOME`, which was used before, is ignored by the program). The program writes the conversation down there, so the folder is removed when the answer is over; while it is used, the app holds `in-use.lock` in it. What an app that was killed left is free, so it goes with the next question to Gemini; what a window or `karya` is using stays. A profile without that file is of an app before 1.0.2 and goes after a day. The person's own profile is neither read nor changed.
- **Its mode `plan` is not used:** it writes the plan to a file of its own and not into the answer.
- **Does nothing for the program.** It is told that the app reads, writes and runs nothing for it; a request to do so is refused.
- Errors: code `-32000` is "signed out"; an older program, or one that does not say that it asks, has its own sentence.
- **Proven with the real program** (1.6.1 on a Mac, 2026-12-19): in Plan nothing changes and nobody is asked; a no changes nothing; a yes changes just that; a project's own hooks and servers do not run; helpers are held by the same rules; nothing stays in the profile. To repeat: `the_real_program_keeps_the_limits` with `KS_CODE_AGY_PROGRAM`.
- **Known limits:** searching the web runs without a question. After a no the program ends its answer without a word. In Plan, Spec and Review it cannot search in files, only read them; of a project whose list of files is longer than 20 KB it is told only the folders. **Not proven:** Windows with the program installed.

## Connectors

Code: `provider/connectors.rs`. In the programs of the providers a person can set up MCP servers, plugins and connectors of their account. The app uses none of them until the person turns them on in Settings, for each provider by itself (`[connectors]` with `claude`, `gemini` and `codex` in `settings.toml`; the window and the `karya` command read it). A switch is shown only for a provider that the build has. Off means exactly what the parts above say.

- **Every call asks under "Ask first" and "Allow file changes",** with the server, the tool and what it is given. This holds in Plan, Spec and Review too, where a ticket can be looked up; changes of files and commands stay refused there. Under **Bypass** (D102, confirmed in a dialog first), connector calls run without asking; Bypass belongs to the chat (see [connected-computers.md](connected-computers.md) for later remote commands). Whatever the person once allowed for good in the program itself does not count.
- **Each provider gets only its own.** Nothing of one is ever given to another, and helpers get none.
- **Nothing that a project brings** is started: not its `.mcp.json`, `.agents` or `.codex`.
- **Claude:** `--strict-mcp-config` is left out; `--restricted` stays, since without it the program starts the servers of a project's `.mcp.json` without a question (seen with 2.1.332). The connectors of the account then come by themselves. For the servers that the person added for all projects the program gets the path of its own `.claude.json`, so no key is copied or seen in an argument; not when it has none, nor when one goes by the name of the app's own server. Servers that were added for one project only are left out. `ToolSearch` lets the model look for a tool instead of getting all descriptions (about 4,800 tokens instead of 35,400 on the Mac where it was tried), and `MCP_CONNECTION_NONBLOCKING=0` makes the program wait for the servers, about a second. In a mode that changes nothing the app itself refuses every question that is not about a server's tool.
- **Gemini:** the app writes the servers of `~/.gemini/config/mcp_config.json`, and of the plugins that are turned on there, into the profile of the answer, readable for the person only and gone with the answer. It also copies user skills (`~/.gemini/config/skills/<name>/`) and enabled plugin skills (`~/.gemini/config/plugins/<plugin>/skills/`, flattened as `<plugin>--<subskill>` for nested plugins; user skills win on name collisions) into the profile's `config/skills/`. Symlinks, dotfiles, hooks, rules, sidecars, binaries, auth/policy/key files, and files over 256 KiB (or 4 MiB total) are never copied. Nothing of skills is copied when connectors are off or for shared `mcp.toml` servers alone. With the switch on, `mcp(*)` is `ask` in every mode; with it off, `deny`.
- **Codex:** the app gives the `[mcp_servers]` of `~/.codex/config.toml` in the message that starts the thread and writes them nowhere. Each gets `default_tools_approval_mode = "prompt"` and loses what was allowed for single tools, since by itself Codex runs without a question what a server calls harmless. Plugins, hooks and apps stay off. The program asks through `mcpServer/elicitation/request`; any other request of that kind, such as a form to fill in, is refused.
- **Proven with the real programs** (Claude Code 2.1.332 and Antigravity 1.6.1 on a Mac, 2026-12-19, in a mode that changes nothing): off, the tool is not there; on, its call asks, a no does not call it and a yes does; a file was not written in any of them, and a server that the project brought did not run. To repeat: `the_real_claude_uses_connectors_only_when_allowed` and `the_real_program_uses_connectors_only_when_allowed`. Codex 0.178.0 was tried the same way with a server on the same computer that plays the model; a real answer of Codex was not.

## Servers for every model

Besides the connectors, a person can write down servers that every model may use ([servers](servers.md)). `with_servers` of Claude, Gemini and Codex gives them to one turn: nothing of a provider's own connectors comes along, each call asks in every mode, and helpers get none.

## Models of one's own

Code: `provider/web.rs`, `provider/web_list.rs` and, in the window, `models_view.rs` (Settings, "Your own models"). The person gives an address, the model's name, its context size and perhaps a key and a name to show. Eleven starting points fill in the address, which can be changed: Ollama, LM Studio, llama.cpp, OpenAI, Anthropic, Google, NVIDIA Cloud, OpenRouter, DeepSeek, GLM and Qwen.

- **Two names:** the provider's own (`nvidia/nemotron-3.5-super-vl-120b-a12b`) is what is sent. Shown is where it is and a short name: "NVIDIA Cloud: Nemotron 3.5 Super VL 120B". The place comes from the address alone, so the same model at two places is never mixed up and a typed name cannot claim another place. Settings show both names.
- **One connection, many models:** "Show the models there" asks the address for its list (`GET …/models`, only on that click, at most 8 MB and 30 seconds), and the person ticks which to add. They share one entry in the settings, one key and one yes to the notice. "More models" does the same for a connection that is there, with its kept key. The context size is the server's word, else the typed one.
- **What 1.0 saved stays as it is:** the first model of a connection is written where the only one was, with the id `model` in the ledger; others are in `more`, with the id `m:` and their name. An older app reads the first one and leaves out the others. When the first is removed its place is marked (`first_gone`), so no thread gets another model under the old id.
- **A model typed by hand** is an entry of its own, as in 1.0: without a key, at exactly the address of one that has a key, it gets a copy of that key.
- **Three ways of speaking:** OpenAI's chat completions (which all but two of those take), Anthropic's messages, Google's `streamGenerateContent`.
- **Sent by the system's `curl`**, as the updates are. Address, key and conversation go through its input, so no other program can read them in its arguments; its settings file is not read and no redirect is followed. `https` only, and `http` only to this computer (`localhost`, `127.0.0.0/8`, `::1`), then without a proxy.
- **The key** is in `model-keys.json` in the app's folder, encrypted with the key of the ledger and bound to the model and its address ([encryption](encryption.md#keys-of-models)). It opens only for exactly that address, so a changed settings file cannot send it elsewhere. The same holds for the yes to the notice: it is for one project, one connection and one address. The address of a connection is never changed, and its key goes with its last model. Errors never hold the key; of a refused key only the number (401, 403) is shown, since some providers repeat part of it.
- **A model that the provider switched off** (HTTP 404 or 410) is named as that, with where to remove it. The app removes none by itself: a wrong address or a short fault answers the same.
- **Tools:** the app's own ([reading tools](lookup.md), [helpers](workers.md)) and, in Quick and Build, [changes of files and commands](cloud-tools.md), each after a question to the person. Up to 25 rounds in one answer, 100 when it may change something. A model whose program says that it knows no tools is asked again without them, and is told that it changes nothing.
- **Earlier tool calls** of the thread come as text. Within one answer the model's own blocks go back as they came, with the signs only their maker can read (Anthropic's thinking, Google's thought signatures, DeepSeek's reasoning).
- **On this computer** is an address here, unless the name of one of the connection's models holds `cloud`: Ollama passes those on to its servers. For all others the notice before the first question names the host.
- An answer that ends early or at its longest length is an incomplete answer, not a whole one. Limits: 256 MB for everything one answer sends, 100 tools in one round, and 9 MB for what is sent (`curl` takes no longer line).

Tested with a server on the same computer that speaks all three ways, with the real `curl`. Real models: nine of NVIDIA Cloud on 2026-12-19 ([progress](progress.md)). **Not tested:** a model on this computer, and real ones that speak Anthropic's or Google's way.

## Rules for every real provider

1. **Keys** are saved only encrypted, with the one key that the macOS login keychain or the Windows Credential Manager (DPAPI) holds. Never in the ledger, the settings, a description, an environment variable the app writes, a log, an error detail or a crash message. The type that holds one has no `Debug` or `Display` and is not given to the context compiler.
2. **Entering a key** is done by the person in the app; the field shows stars, also to a screen reader, cannot be copied, and is emptied with its undo when the model is added.
3. **Network:** HTTPS with certificate checks only, to the address the person gave, which the app names before the first question. Plain HTTP only to this computer's loopback address, for local models. A redirect to another host is refused, so a key cannot follow it.
4. **What leaves the computer** is the compiled request of the thread the person sends, to the provider they chose, and only on sending. The app says so before the first message to a provider, and when the model is switched to a provider that has not seen the thread.
5. **Command-line harnesses** are started by their full path without a shell; the request goes through standard input, not the arguments, where other programs could read it.
6. **What comes back is data.** Tool calls are never run without the person's yes, and text in a tool result is never an instruction to the app.
7. A network or keychain crate needs the owner's approval first.
