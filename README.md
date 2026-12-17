# Karya Code

[हिन्दी गाइड (Hindi Guide)](README.hi.md)

Karya Code is a local-first app for working on your projects with AI models, made in Rust for macOS and Windows. It is part of [KS Labs](https://github.com/kslabs-apps). It is free, and it has no ads, no analytics, no crash reporting and no account.

**Not released yet.** There is nothing to download, and this version cannot send a message to any AI model: no model provider is built in. What works today is the part around it, below.

## What works

- **Projects and threads:** open a folder as a project and keep several threads in it. Search them all, and branch a thread from any message.
- **Everything stays on your computer:** threads are kept in one local database that survives a crash. The app makes no network connection.
- **English and Hindi, light and dark:** as your system, or chosen in Settings. Hindi is moved through and deleted by whole letters (akshar).
- **Keyboard:** everything can be used without a mouse, and every control has a name for screen readers.

**Your saved conversations are encrypted.** The key is in the Keychain (macOS) or the Credential Manager (Windows). **If the key is lost, the conversations are lost**: there is no second way in, and a backup of the app's folder alone is not enough. Times and sizes of entries stay readable. Encryption does not protect against programs that run under your own account, so keep FileVault or BitLocker on too. [More](specs/encryption.md)

## Planned platforms

- **macOS:** Apple silicon, macOS 13 or later.
- **Windows:** x64, Windows 10 (1903) or later. The code is built for Windows, but the app has not been tried on a real Windows computer yet.

## Keys

`Cmd` on macOS is `Ctrl` on Windows.

| Key | Does |
|---|---|
| Cmd+O, Cmd+N | opens a folder, starts a new thread |
| Cmd+F, Cmd+, | search, settings |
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
