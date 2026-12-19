# Karya Code

[हिन्दी गाइड (Hindi Guide)](README.hi.md)

Karya Code is a local-first app for working on your projects with AI models, made in Rust for macOS and Windows. It is part of [KS Labs](https://github.com/kslabs-apps). It is free, and it has no ads, no analytics, no crash reporting and no account.

## Download and install

Get the file for your system from the [latest release](https://github.com/kslabs-apps/karya-code/releases/latest).

- **macOS:** open `ks-code-v…-macos-arm64.dmg` and drag Karya Code into Applications. The app is not signed by Apple: open it once, then allow it in **System Settings › Privacy & Security › Open Anyway**. macOS then asks whether the app may use its one key in the Keychain.
- **Windows:** open `ks-code-v…-windows-x64.msi`. It installs for your user only, without administrator rights. The installer is not signed: if SmartScreen asks, choose **More info › Run anyway**.

## What works

- **Projects and threads:** open a folder as a project and keep several threads in it. Search them all, and branch a thread from any message.
- **Claude with your own plan:** install [Claude Code](https://code.claude.com) and sign in to it yourself. Karya Code starts that program and shows its answer; it never sees your password or sign-in. In a project's folder it reads files, and asks you before each change and each command. For one thread you can allow file changes, or everything, until the app closes.
- **Gemini with your own plan:** install Google's Antigravity program (`agy`, 1.6.1 or newer) and sign in to it yourself. Karya Code asks you before each change and command, and the project's own hooks do not run.
- **Models of your own:** in Settings, add a model that runs on your computer (Ollama, LM Studio, llama.cpp), or one from NVIDIA Cloud, OpenAI, Anthropic, Google, OpenRouter, DeepSeek, GLM or Qwen with your own key. The key is saved encrypted on your computer. These models read what you share and answer; they do not change files.
- **Plan → Spec → Build → Review:** let a model write a plan, then turn it into a spec: which files change, the edge cases, and how each point is checked. Lock it, and Karya Code saves it in your project as `specs/<name>.md`, never over another file. The build keeps to the locked spec, and another model reviews the work against it with one click. In a hurry, approve the plan and build it at once. While a model plans or writes a spec, it changes nothing.
- **The spec stays true:** a locked spec is a file in your project (`specs/<name>.md`). When you revise it, Karya Code shows what changes in that file before it writes anything, and a model that builds keeps the file up to date with the work.
- **Files:** look at the project's files and at where Git stands, beside the chats. It works with Bitbucket, GitHub, GitLab or a server of your own.
- **Helpers:** a model can give parts of the work to several other models at once (5, or up to 12 in Settings). A helper changes files only in its own copy, and you decide whether the changes come into your project (this needs a git repository).
- **Your connectors, if you want them:** switches in Settings let models use the MCP servers and connectors that you set up in each provider's own program. They are off until you turn them on, you are asked before every call, and one provider never gets another one's.
- **Notes and private threads:** models note decisions for the project, and threads can look things up in each other. A thread you mark as private is closed to the others.
- **You are told first:** before the first question of a project goes to a provider's servers, the app says what is sent and waits for your yes.
- **Log helper:** an extension that puts debug logs on the right line, and lists, comments and removes them, for JavaScript, TypeScript, Python and PHP. You can switch it off or uninstall it.
- **In the terminal too:** the `karya` command goes on with the same threads. Each thread has a button that opens it in a terminal, and Settings says how to set the command up.
- **Your threads stay on your computer**, in one local database that survives a crash. When you send a message, the thread goes to the model you chose, through that provider's own program or to the address you added. Besides that, Karya Code goes online only to look for a newer version, and only when you ask or turn that on in Settings (it is off at first).
- **English and Hindi, light and dark:** as your system, or chosen in Settings. Hindi is moved through and deleted by whole letters (akshar).
- **Keyboard:** everything can be used without a mouse, and every control has a name for screen readers.

**Your saved conversations are encrypted.** The key is in the Keychain (macOS) or the Credential Manager (Windows). **If the key is lost, the conversations are lost**: there is no second way in, and a backup of the app's folder alone is not enough. Times and sizes of entries stay readable. Encryption does not protect against programs that run under your own account, so keep FileVault or BitLocker on too. [More](specs/encryption.md)

## Platforms

- **macOS:** Apple silicon, macOS 13 or later.
- **Windows:** x64, Windows 10 (1903) or later.

## Keys

`Cmd` on macOS is `Ctrl` on Windows.

| Key | Does |
|---|---|
| Cmd+O, Cmd+N | opens a folder, starts a new thread |
| Cmd+F, Cmd+, | search, settings |
| Cmd+Shift+E | the project's files, or the chats |
| Ctrl+Tab, Ctrl+Shift+Tab | next, previous thread |
| Enter, Shift+Enter | sends, new line |
| Esc, Cmd+. | stops the answer |

## Build it yourself

You need [Rust](https://rustup.rs) and [Node.js](https://nodejs.org) 26, and on Windows the Visual Studio Build Tools with the Windows SDK.

```sh
git clone https://github.com/kslabs-apps/karya-code
cd karya-code
cargo run --release                  # the app as it will be released
cargo run --release --features dev   # "Karya Code DEV", with a test provider that answers by itself
```

Checks before a pull request:

```sh
npm ci
bash scripts/prepush.sh --all
```

How it is made is in [specs](specs/index.md), and what changed is in the [changelog](CHANGELOG.md).

## Licence

[MIT](LICENSE). The licences of the libraries in the app are listed by `node scripts/licences.mjs check`, and their texts go with every build.
