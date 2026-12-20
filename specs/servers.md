---
type: Specification
title: Servers for every model
description: The person's own MCP servers on this computer that every model may use, the file they are in, how each provider gets them, and the app's own client for models by API.
tags: [mcp, servers, security, keys, tools]
---

# Servers for every model

Code: `crates/ks-code-core/src/mcp.rs` (the file), `provider/connectors/mcp_client.rs` (the client), `with_servers` in the three adapters, `src/servers_view.rs` (Settings). These are apart from the [connectors](providers.md#connectors), which belong to one provider's program and stay with it.

## The file

`mcp.toml` in the app's data folder, beside `settings.toml`. Without it there are none, nothing starts and no token is spent.

```toml
[[server]]
name = "tickets"
command = "npx"
args = ["-y", "@example/tickets-server"]
pass_env = ["TICKETS_TOKEN"]
enabled = true
```

- **`name`:** a-z, 0-9 and `-`, up to 32. Models and questions show it as `shared-tickets`, so that it is never taken for a server of the app (whose tools run without a question), of a provider's program, or of the person's settings there.
- **`command`:** the name of a program, looked for as a provider's program is (`PATH` without relative folders, then the usual places), or its whole path. Always handed on as a whole path. A relative one is refused, and on Windows also `.cmd` and `.bat`, which run through its command line. There `npx` is such a file: give `node` with the script's path.
- **`pass_env`:** names of variables of the app that the server is given. **Never a value:** `env` in the file is refused, and so is `${…}` in `args`, which one of the programs would fill in for everyone to read. What is in `args` itself can be read by other programs on the computer: no key belongs there. An app that was not started from a terminal does not have the variables of the person's shell.
- **`enabled`:** off without it. The switch in Settings changes this one word in the file and leaves the rest as the person wrote it; when the file says something else of the server by then, nothing is changed.

**One mistake and there are no servers,** from the whole file. Settings says which line or server it is, and never repeats what stands there, since it may be a key. Only local programs over their input and output; an address is an unknown field.

## The rules

1. **Every call asks,** with the server, the tool and what it is given, in every way of working, also in Plan, Spec and Review, and also with Bypass: the questions are of the kind (`AskKind::Other`) that Bypass never answers. A command that starts a server's program by itself is a command, not a call: with Bypass it does not ask, but for the app's [own helpers](karya-browser.md#a-command-of-the-model), and those only by their names. The browser helper, started so, [does nothing](karya-browser.md#the-persons-yes): it takes only calls that the person allowed in the window, so it cannot be used from the `karya` command.
2. **Only for this turn.** The list is read when a turn starts; the programs end with it. The adapter that the turn asks is a copy with the servers (`with_servers`); the one that helpers are asked through has none, so a helper cannot get one.
3. **Only those that are on** and whose program is there.
4. **Not in the project.** A server does not stand in the project's folder: `npx` or `python -m` would run what the project brings. It stands in the person's home folder.
5. **Not with the app's variables.** It knows the usual ones (`HOME`, `PATH`, `TMPDIR` and the like) and those in `pass_env`.

A server runs with the person's rights: what it does by itself, the app does not see. The switch says so.

## In the providers' programs

On macOS each program gets `/bin/sh` with a fixed text of the app as the command. It goes to the other folder, forgets the variables that are not named, and becomes the server. Command and arguments of the server follow as separate arguments and are never read as a command. **On Windows** the small `karya` beside the app does the same (`karya --start-server`, [the command](cli.md)), and ends the server with itself. Without that file no server is given.

- **Claude:** one more `--mcp-config`, as an argument without any value of a variable (`"TICKETS_TOKEN": "${TICKETS_TOKEN}"`, which the program fills in). With the connectors off, `--strict-mcp-config` stays, so these are the only ones. In a mode that changes nothing, only the tools of these servers are asked about and the rest is refused.
- **Gemini:** in the profile of the answer, with the rule `mcp(*)` as `ask`; without any server it stays `deny` ([CD-014](issues.md)). No value of a variable is written down; the program hands on its own.
- **Codex:** in the message that starts the thread, with `default_tools_approval_mode = "prompt"`, and the names in `env_vars`.

**Proven with the real program** (Claude Code 2.1.332 on a Mac, 2026-12-20, without a model): it fills in the variable, and the server stands in the other folder, gets its arguments as they are, and no further variable of the app. The questions were tested with programs of our own that stand for the three. **Not proven:** that Antigravity hands on the variables in `pass_env`, and a call in an answer of a real model.

## For models by API

Code: `provider/web_servers.rs` (the servers of one answer), over the client. They start together when the answer does, and the question to the model waits for them; Stop counts at any moment, because all waiting is done beside the answer.

- **Names:** the model sees `shared-tickets__look`, a dot becoming `_`. A name above 64 signs is left out, and so is what comes after 100 tools of all servers together.
- **Every call asks** with exactly what is sent. A "no" calls nothing, and "Allow all file changes" is a yes for that one call only.
- **One that does not start** is left out, and the model is told its name.


- **Protocol** 2025-11-25 is asked for, and the versions since 2024-11-05 are taken. The server gets nothing of the app: no files, no model, no question to the person. `ping` is answered, anything else refused.
- **Time:** 30 seconds to start, 15 to list, 120 for a call, also for a server that never stops talking. The late answer to a call is thrown away.
- **Size:** 100 tools of a server, 2,000 bytes of a description, 20,000 of a schema and of a result, 32 MB of a line. A tool with a name that not every provider takes is left out, and only what was listed can be called.
- **The end:** dropping it, or Stop, ends the program and what it started, as for a provider's program. What a server puts in a process group of its own, or leaves behind when it ended by itself, goes on.
- What it says on its error output is shown to nobody, as it may hold keys.
