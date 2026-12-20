---
type: Specification
title: karya-voice
description: The optional program that turns speech into text on this computer, its engine and models, the microphone, the encrypted dictionary, its dependencies and downloads, and what is decided and what is not.
tags: [extension, voice, whisper, microphone, encryption, macos, windows]
---

# karya-voice

Dictation into the prompt field without a network, for Apple silicon and 64-bit Windows. **Design, with a first part built** (2026-12-20): messages, the program's work, cutting at pauses, dictionary and settings, tested with a made-up engine and microphone. No real engine, no real microphone and nothing in the window yet: the program refuses every model. No outside package was added, nothing downloaded. What is marked **?** was not tried or measured.

Decided by the owner (D71): a program of its own in `crates/ks-code-voice`, whisper.cpp with whisper-large-v3-turbo, Silero VAD, words of the workspace as the prompt, and an encrypted dictionary that learns from corrections, for English, Hindi and Hinglish. **Not in this version:** keeping recordings, and training (LoRA).

## A program of its own

- A workspace member but no default member, as `karya-computer`: no build of the app, the disk image or the installer has it.
- **Off costs** 0 ms at the app's start, no process, no memory and no token. On, it still costs no token: what it gives is text that the person then sends or not.
- The app has only what is said between the two, the page in Settings, the button and the words on them. That is not literally 0 KB in the app; to be measured, aim under 100 KB **?**. Nothing is looked at on disk before the window is there. The limits stay: cold start under 400 ms (Mac) and 700 ms (Windows), `karya` under 100 ms.
- The C++ sources are compiled only with the crate's feature `engine`. Without it `cargo test --workspace` tests everything else and needs no new tool.
- If the engine crashes, its process ends and the app says so. The app and the text in the field are untouched.

## What the person sees

1. Settings, Extensions, "Dictation": size of the download, what it needs, **Install**. The download shows progress, can be stopped and goes on later. **Uninstall** is on the same page.
2. A microphone button at the prompt field and a key. Press to start, press again to end; Esc throws it away. While it listens the button and a line at the field say so, besides the system's own sign.
3. Text goes in at the cursor, through `Field::insert`, so one Undo takes it out. **It is never sent by itself.** If the thread was changed meanwhile, it goes to the draft in which it was begun.
4. After a pause of 30 s without speech, and after 5 minutes in all, listening ends by itself.

Text appears at the end of each spoken part (a pause found by the VAD), not word by word.

## Parts

| Part | Where | |
|---|---|---|
| messages | `crates/ks-code-voice/src/protocol.rs` | built |
| the program's work, with the traits `Engine` and `Microphone` | `program.rs` | built |
| cutting at pauses | `cutter.rs` | built |
| dictionary, learning, choosing words | `words.rs` | built |
| the model files | `model.rs` | their addresses, sizes and checksums; built |
| the person's choices, and the dictionary's file | `crates/ks-code-cli/src/voice.rs`, `[voice]` in `settings.toml` | built |
| sealing | `ledger/seal.rs`, `close_words` and `open_words` | built |
| download and page | app, [Extensions](extensions.md) | built |
| button, key, inserting | app | open. The program starts at the first use and ends after 5 minutes without use, which frees its memory |
| microphones | `mic_mac.rs`, `mic_windows.rs` | open. 16 kHz, one channel, 32-bit float |
| engine | `engine.rs`, `engine/shim.cpp` | open. whisper.cpp behind about five C functions of our own |

### Messages

One JSON object in each line, at most 64 KB, over input and output; on the Mac over a socket (see there). Sound never leaves the program and is never written to disk.

| To the program | |
|---|---|
| `load` | the two model files, which the app has checked |
| `start` | a number, the language, the words to expect |
| `stop` | ends listening; the rest of the text still comes |
| `cancel` | ends it, also while the engine works; no text comes any more |

| From the program | |
|---|---|
| `ready`, `listening`, `level` | the level is 0 to 100, about ten times a second |
| `text` | what was said up to a pause |
| `done` | nothing more comes: stopped, cancelled, silence, limit or failed |
| `problem` | a word for which the app has the text, never a text of the engine |

The app counts the number up with each dictation, so nothing of an earlier one is taken for the present. When the input ends, the program stops listening and ends.

**Cutting:** a part ends after 0.7 s without speech, or after 28 s, since the engine works on 30 s at a time. 0.3 s from before the speech is kept. Listening ends after 30 s without speech and after 5 minutes in all.

## Engine

| Way | For | Against |
|---|---|---|
| **whisper.cpp 1.9.6 in our tree, with a small C++ file of our own** (advised) | newest version; one process; no binding crate; we expose five functions instead of a struct with about 50 fields that must match byte for byte | we take over updates; CMake is needed to build |
| `whisper-rs` 0.16.0 with `whisper-rs-sys` 0.15.0 (both Unlicense) | ready-made | brings `bindgen` and the `cmake` crate and their trees, still needs CMake, follows whisper.cpp months later, one author |
| whisper.cpp's own `whisper-server` or `whisper-cli` | no binding at all | the server opens a port on the computer for any program; the command loads the model for each sentence; neither has the microphone |

- **CMake, not the `cc` crate.** On the Mac whisper.cpp prepares about 37 shader files and puts them into the program; its CMake files do that. Doing it again with `cc` (1.14.0, in the lock) would need no new tool, but means keeping the list of sources, flags and shader steps by hand with each version. It stays the way out if CMake is not wanted. `build.rs` starts `cmake` itself, so the `cmake` crate is not needed.
- **Options:** static; no tests, examples or server; no OpenMP (its library would have to be shipped), no OpenBLAS, no Core ML (a second model of 1.17 GB), no KleidiAI (fetched while building). No build step may fetch anything.
- **Mac:** Metal, with the shaders as text inside (`GGML_METAL_EMBED_LIBRARY`). They are compiled when the program first runs, so no full Xcode is needed, which this Mac does not have (Command Line Tools only). The first use is slower for it **?**.
- **Windows:** the processor, with AVX2. A processor without it is told so, before any download. **Vulkan is not in the first version:** building it needs the Vulkan SDK, and drivers differ. It is the next step if the processor is too slow.

**Voice detection:** whisper.cpp's own, with a Silero model in its format. So no `onnxruntime`. It cuts off silence, which is also what stops Whisper from inventing sentences in it.

## Models

Never in the `.dmg` or `.msi`. Sizes and SHA-256 were read from Hugging Face's file list on 2026-12-20 and stand in the program; a file that does not fit is deleted and never opened. Addresses name a fixed revision, not `main`.

`https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/<file>`

| File | Bytes | SHA-256 | |
|---|---|---|---|
| `ggml-large-v3-turbo-q5_0.bin` | 574,041,195 | `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2` | **default on the Mac** |
| `ggml-large-v3-turbo-q8_0.bin` | 874,188,075 | `317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1` | perhaps the default on Windows: one published test on a processor has it over three times as fast as q5_0. To be measured **?** |
| `ggml-small-q5_1.bin` | 190,085,487 | `ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb` | for a slow laptop; clearly weaker in Hindi **?** |
| `ggml-large-v3-turbo.bin` | 1,624,555,275 | `1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69` | not offered: three times the size |

`https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v6.2.0.bin`, 885,098 bytes, `2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987`.

**Licences:** all MIT: Whisper's models (OpenAI), the converted files (ggerganov/whisper.cpp), Silero (Silero Team) and whisper.cpp with ggml. Their texts go with the program.

**Download:** the system's `curl`, as for [updates](updates.md): https only, a limit on the size, into a `.part` file that can be continued, then the SHA-256, then renamed. The only connection karya-voice ever causes, and only after Install. Hugging Face sees the person's address; the page says so.

**Which model on Windows:** after the install a short built-in test sentence is timed. If it takes longer than three times its length, the small model is offered, with what it costs in quality. The person decides.

**Where:** models and dictionary in `voice/` in the app's data folder, the program in `extensions/karya-voice`. Uninstalling removes both and the setting. The microphone's permission on the Mac only the person can take away; the page says where.

## Microphone

No crate: each system has a small C interface that converts to 16 kHz by itself.

| | Mac | Windows |
|---|---|---|
| Interface | Audio Queue (AudioToolbox), about 150 lines by hand **?** | `waveIn` (`winmm`), about 120 lines by hand **?** |
| Instead | `objc2-avf-audio`, not in the lock | WASAPI with `windows` 0.62.2 (in the lock), through COM |
| For both | `cpal` 0.18.2 (Apache-2.0): not in the lock, with its own audio crates, and converting to 16 kHz stays ours | |

### Mac: whose permission?

macOS gives a permission to the *responsible* program, and a program started by an app is normally the app's. So a plain `karya-voice` started by Karya Code would ask for **Karya Code**. Then:

- the app itself would need `NSMicrophoneUsageDescription` and the entitlement `com.apple.security.device.audio-input`, also for everybody without dictation;
- every program that the app starts, a model's commands included, could listen.

Therefore an app bundle of its own, `Karya Voice.app` (`com.ks.code.voice`, for DEV `com.ks.code.voice.dev`), without a Dock icon, started through the system (`open`). It alone has both the text in its `Info.plist`, in English and Hindi, and the entitlement, with the hardened runtime. `scripts/mac/sign-app.sh` gives no entitlements today and needs an optional one. **Karya Code's own `Info.plist` and signature do not change.** To be proven by a trial first **?**.

It connects to a socket that the app opened in a folder only the person can read. Before it listens it checks that the other side is Karya Code with the signature of the same certificate, so that no other program can use its permission. An ad hoc build cannot prove that; only a DEV build may skip the check.

The person is asked at the first use, not at the install. After "Don't allow" macOS does not ask again: the button then says so and opens the right page of the system's settings. The grant is bound to the bundle id and the certificate, so it should outlive updates **?**; with an ad hoc signature it does not.

### Windows

No question for each program. There is one switch for all desktop apps: Settings, Privacy & security, Microphone, "Let desktop apps access your microphone". When it is off, opening fails or gives silence **?**; either is told apart from "nothing was said", and the page opens `ms-settings:privacy-microphone`.

## Languages

Whisper decides for one language in each 30 s and knows no Hinglish.

| Setting | Told to Whisper |
|---|---|
| English | `en` |
| Hindi | `hi`; gives Devanagari |
| Hinglish | `hi`, with a prompt in mixed text. Whether English words come in Latin letters has to be measured **?** |
| Automatic (default) | the more likely of English and Hindi only, so that Hindi is never taken for Urdu and written in its script |

Always the task "transcribe", never "translate". Published tests of the larger large-v3 give about 30% wrong words for mixed Hindi and English speech. **Hinglish will be the weakest part,** and the dictionary repairs words, not sentences.

## Words

**Prompt.** Whisper takes at most 224 tokens, and Devanagari needs many for a word. So in this order until it is full: the dictionary's words used last, the project's name, names of open and changed files, identifiers of the open file that a dictionary would not have, languages and libraries of the project. Made anew at each start of listening, on the app's side, in memory. Files that git ignores and everything that looks like a key are left out. It stays on the computer.

**Learning.** The app remembers what was put in, and compares it with what the person sends, word by word:

- one to three words changed into one to three others are a correction when at most two in five letters differ ("cargo tommel" to "Cargo.toml"), or when one word became one of the other script ("गिटहब" to "GitHub"). A large letter at the start alone is none;
- the right word goes into the prompt from the first time. The wrong one is **replaced by itself after the same correction twice**, never when it is one of about 60 very common words. The newest correction of a word counts;
- who changes a replacement back removes it;
- nothing is learnt that has four digits or more, an `@`, `//` or a backslash, is longer than 40 letters, or looks like a key. Nothing is to be learnt in a private thread, which the window has to see to;
- at most 500 entries; the one unused for longest goes first. The page in Settings shows the list: change, remove, add, remove all, learning off.

**A limit:** a person who changes a word to another one that is written almost alike, and means it, twice, teaches a mistake. It shows in the list, and changing it back once removes it.

**Encrypted:** `voice/words`, sealed whole with the **ledger's key** (XChaCha20-Poly1305) and a mark of its own as associated data, so that it can stand for nothing else and opens with no other ledger. No second entry in the Keychain, so no further question. The program never gets the key: the app opens the dictionary and hands over words. One that does not open is an error, and nothing may be written over it. Limits are those of [encryption](encryption.md): a lost key loses the dictionary, and an older copy of the whole file is not noticed.

## Security

1. Listening starts only with the person's press. No model, tool, command, link or server can start it.
2. Sound is in memory only, and wiped after each part. Text and sound are in no log.
3. No network in the program. The app alone downloads, with `curl`.
4. A model file is checked by SHA-256 before it is read for the first time, and its size before each use.
5. What was said is a draft. It is never sent or run by itself.

## Dependencies

**No outside package is added; the owner decides.** The program has `serde`, `serde_json` and `zeroize` (wipes sound from memory), all direct dependencies of the app before. `Cargo.lock` has only the new member itself.

| Name | Version | Licence | In the lock | Size | Why | With none |
|---|---|---|---|---|---|---|
| whisper.cpp with ggml, as sources in `crates/ks-code-voice/engine/` | 1.9.6, commit `96ec4d9823e9d0211944172da35f9f29134af990` | MIT | no | only what is built; a few MB, unknown until it is here | the engine | none without a network that does Hindi on both systems |
| `sha2` | 0.10.9 | MIT or Apache-2.0 | yes, shipped with the updates | 0 to download | checks the models | the systems' own (CommonCrypto, BCrypt), about 60 lines by hand |
| `serde`, `serde_json` | as in the lock | MIT or Apache-2.0 | yes, direct | 0 | messages | |

`cc`, `cmake`, `bindgen`, `cpal`, `whisper-rs`, `ort`, `windows` and `objc2` are not needed as direct dependencies. `scripts/licences.mjs` sees crates only: whisper.cpp, ggml and the models have to be named in it by hand, and it must not put them into the app's own list.

## Building

| Needed | This Mac | CI |
|---|---|---|
| C and C++ compiler | there (Command Line Tools) | there |
| **CMake** | **missing** | part of GitHub's images as a rule; to be checked in the first run **?** |
| full Xcode, `metal` | missing, not needed | not needed |
| Ninja, Vulkan SDK, libclang | not needed | not needed |

CMake 4.5.2 (BSD-3-Clause), `cmake-4.5.2-macos-universal.tar.gz` from Kitware's releases on GitHub, with Kitware's own list of checksums. Unpacked into a folder, no installer and no administrator. It is a tool for building and never shipped.

Size of the finished program: 3 to 8 MB **?**. Its own download with the suite's signed check; how it is released is open.

## Tests

- **Without the engine, in every CI run:** messages with nonsense in them, the choice of words, learning, sealing, the order of a download (broken off, wrong sum, too large, no space), uninstalling, inserting into the field.
- **With the engine, from a WAV file, no permission needed:** made with the Mac's own voices (Lekha for Hindi, Aman, Rishi and Tara for Indian English), with silence and noise. Errors in words, time and memory for each model. **Made voices are far easier than people:** this proves that it works, not how good it is.
- **The limits:** start of the app with and without it installed, and `karya`.
- **With the person, on each system:** the question, refusing it, speaking in all three ways, another microphone, taking a headset off, and sleep.

## Steps

1. Trial on the Mac with nothing new: `Karya Voice TRIAL.app` is built and waits for the person to open it. It shows whether an ad hoc app of its own gets the microphone. Whether the permission stays its own when Karya Code starts it is the next trial.
2. **Done:** the parts without the engine, with tests.
3. The engine, from WAV files, on the Mac; measure the models.
4. Microphone, page, button; a DEV build.
5. Windows: build in CI, measure on the laptop, choose its default model.
6. Packaging and release, each with the owner's yes.

## Open questions for the owner

| Question | Advised |
|---|---|
| whisper.cpp 1.9.6 as sources in our tree? | yes |
| CMake to build it? | yes, as an unpacked folder |
| `sha2` 0.10.9 as a direct dependency? | yes; it is shipped already |
| q5_0 instead of the full model? | yes: 574 MB instead of 1.6 GB |
| A small model as the choice for slow laptops? | yes, offered and never chosen silently |
| Windows on the processor only, at first? | yes; Vulkan after measuring |
| `Karya Voice.app` of its own on the Mac? | yes; otherwise Karya Code and all it starts could listen |
| Dictionary with the ledger's key? | yes; no second question by the Keychain |
| Page and button in the app although it should cost 0 KB? | yes, as for the log helper; the engine stays out |
| Press to start and stop, or hold? | press; Hold can come later |
| Which key? | Ctrl+Shift+Space on both, if nothing has it; can be changed |
| Send by itself after speaking? | never |
| Automatic language? | yes, between English and Hindi only |
| Hinglish in Latin letters or mixed? | mixed, as Whisper gives it, until measured |
