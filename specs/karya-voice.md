---
type: Specification
title: karya-voice
description: The optional program that turns speech into text on this computer, its engine and models, the microphone, the encrypted dictionary, its dependencies and downloads, and what is decided and what is not.
tags: [extension, voice, whisper, microphone, encryption, macos, windows]
---

# karya-voice

Dictation into the prompt field without a network, for Apple silicon and 64-bit Windows. **Built, but not yet used by a person** (2026-12-20): the engine on both systems, both microphones, the link between app and program, the button, the key and the text in the field. The engine was measured with made voices from files. **No real microphone was opened by this program yet**, and it was not yet started by an installed Karya Code. What is marked **?** was not tried or measured.

Decided by the owner (D71): a program of its own in `crates/ks-code-voice`, what it shares with the app in `crates/ks-code-voice-wire` (1.3.0), whisper.cpp with whisper-large-v3-turbo, Silero VAD, words of the workspace as the prompt, and an encrypted dictionary that learns from corrections, for English, Hindi and Hinglish. **Not in this version:** keeping recordings, and training (LoRA).

## A program of its own

- A workspace member but no default member, as `karya-computer`: no build of the app, the disk image or the installer has it.
- **Off costs** 0 ms at the app's start, no process, no memory and no token. On, it still costs no token: what it gives is text that the person then sends or not.
- The app has only what is said between the two (the crate `ks-code-voice-wire`, see below), the page in Settings, the button and the words on them. That is not literally 0 KB in the app; to be measured, aim under 100 KB **?**. Nothing is looked at on disk before the window is there. The limits stay: cold start under 400 ms (Mac) and 700 ms (Windows), `karya` under 100 ms.
- The C++ sources are compiled only with the crate's feature `engine`. Without it `cargo test --workspace` tests everything else and needs no new tool.
- If the engine crashes, its process ends and the app says so. The app and the text in the field are untouched.

## What the person sees

1. Settings, Extensions, "Dictation": size of the download, what it needs, **Install**. The download shows progress, can be stopped and goes on later. **Uninstall** is on the same page.
2. A microphone icon inside the prompt field, at its right end (as in Claude's prompt box), and a key (Ctrl+Shift+Space). There is no "Dictate" text button (owner, 1.2.0). The icon is there only while dictation is installed and switched on. Press to start, press again to end and keep the text; Esc throws the rest away. While it listens the icon is a filled circle with a stop square, and a line above the field says so with a waveform of 11 bars (1.3.0, below), besides the system's own sign. A soft tone plays when listening begins and ends (1.3.0, below). Its accessibility name says what a press does and names the key ("Microphone: speak to write" / "माइक: बोलकर लिखें", while listening "Finish speaking" / "बोलना पूरा हुआ"). The icon is drawn as a vector in `src/voice_view.rs` (no image file); the field keeps its right end free for it.
3. Text goes in at the cursor, through `Field::insert`, so one Undo takes it out. **It is never sent by itself.** If the thread was changed meanwhile, it goes to the draft in which it was begun.
4. After a pause of 30 s without speech, and after 5 minutes in all, listening ends by itself.

Text appears at the end of each spoken part (a pause found by the VAD), not word by word.

## The wire crate (1.3.0, CD-120)

The app depends on `crates/ks-code-voice-wire` and never on `crates/ks-code-voice`, the crate of the program, as Connected Computers has `ks-code-connected-wire`. A test reads `Cargo.lock` for it (`the app has dictation's wire crate and never its engine`). The wire crate has `serde` and `serde_json` and nothing else, and holds what both ends must agree on:

| Module | |
|---|---|
| `protocol` | the messages, `Report::Level` among them, and the languages |
| `model` | the model files, the setting `Model` and the recommendation of the first-run card |
| `words` | the dictionary and its learning; the app keeps it, encrypted |
| `exchange` | the file `karya-voice-words.v1.json` |
| `client`, `door` (Mac) | the link that both ends open, and the proof of who is at each end |

The program's crate has the rest: cutting at pauses, the languages of stretches, the chime, sound from files, the engine and the microphones. It re-exports `protocol` and `client` for itself. This is the line along which an Open-Core app and an extension could later be split; no licensing is built.

## Parts

| Part | Where | |
|---|---|---|
| messages | `crates/ks-code-voice-wire/src/protocol.rs` | built |
| the program's work, with the traits `Engine` and `Microphone` | `program.rs` | built |
| cutting at pauses | `cutter.rs` | built |
| dictionary, learning, choosing words | `ks-code-voice-wire/src/words.rs` | built |
| export and import of the dictionary | `ks-code-voice-wire/src/exchange.rs`; in the app `voice::export_words`, `try_import`, `import_words` | built (1.3.0) |
| the model files | `ks-code-voice-wire/src/model.rs` | their addresses, sizes and checksums; built |
| the chime | `chime.rs` (made in code), played in `microphone/mac.rs` and `microphone/windows.rs` | built (1.3.0) |
| the person's choices, and the dictionary's file | `crates/ks-code-cli/src/voice.rs`, `[voice]` in `settings.toml` | built |
| sealing | `ledger/seal.rs`, `close_words` and `open_words` | built |
| the page in Settings, the first-run card, the waveform, export and import | `src/voice_settings.rs` | built (1.3.0) |
| button, key, level, inserting, learning | `src/voice_view.rs` | built. The program starts at the first use and ends after 5 minutes without use, which frees its memory |
| the link, both sides | `ks-code-voice-wire/src/client.rs`; who is at each end on the Mac, `door.rs` | built |
| microphones | `microphone/mac.rs`, `microphone/windows.rs` | built, not yet tried with a person |
| engine | `whisper.rs`, `engine/shim.cpp`, feature `engine` | built. whisper.cpp behind five C functions of our own |
| download and page | app, [Extensions](extensions.md) | built |

### Messages

One JSON object in each line, at most 64 KB, over input and output; on the Mac over a socket (see there). Sound never leaves the program and is never written to disk.

| To the program | |
|---|---|
| `load` | the two model files, which the app has checked |
| `start` | a number, the language, the words to expect, and `chime` (1.3.0) only when it is true, so that a program before 1.3.0 still takes a start without it |
| `stop` | ends listening; the rest of the text still comes |
| `cancel` | ends it, also while the engine works; no text comes any more |

| From the program | |
|---|---|
| `asking` | macOS asks the person for the microphone; nothing listens before the yes (1.2.0). An older app passes over it |
| `ready`, `listening`, `level` | the level is 0 to 100, about ten times a second |
| `text` | what was said up to a pause |
| `done` | nothing more comes: stopped, cancelled, silence, limit or failed |
| `problem` | a word for which the app has the text, never a text of the engine |

The app counts the number up with each dictation, so nothing of an earlier one is taken for the present. When the input ends, the program stops listening and ends.

**Cutting:** a part ends after 0.7 s without speech; from 10 s on after 0.22 s, as between two sentences; and after 28 s at the latest, since the engine works on 30 s at a time. 0.3 s from before the speech is kept, and 0.25 s of the silence after it: more of it gave Whisper room to make up words, as "मैं कर दो" after the owner had stopped speaking (CD-024). Listening ends after 30 s without speech and after 5 minutes in all.

**Two limits of Whisper that lose words without saying so** (both found by measuring):

- It writes at most about 220 tokens at once and leaves out the rest. Hindi gets there in some 15 seconds: of 24 s of it, the last third was missing. So long parts end at shorter pauses, and a part that still has too much is cut in two at its quietest place and done again.
- Told to look at less than its 30 s, it is faster, but below 15 s it says short sentences two to twenty times. At half (768 of 1500 steps) it made no more mistakes than with all of it, in half the time. So it looks at 15 s, or at the part and 2.5 s more.

**Quiet speech:** the owner's trial gave -47.6 dB, which is low. What the detector gets is made louder, up to 30 times; the engine does that by itself. Files at -44 and -45 dB gave the same text as loud ones, and noise alone gave none. After 4 s with nothing louder than -48 dB the line at the field asks to speak up.

## Engine

| Way | For | Against |
|---|---|---|
| **whisper.cpp 1.9.6 in our tree, with a small C++ file of our own** (advised) | newest version; one process; no binding crate; we expose six functions instead of a struct with about 50 fields that must match byte for byte | we take over updates; CMake is needed to build |
| `whisper-rs` 0.16.0 with `whisper-rs-sys` 0.15.0 (both Unlicense) | ready-made | brings `bindgen` and the `cmake` crate and their trees, still needs CMake, follows whisper.cpp months later, one author |
| whisper.cpp's own `whisper-server` or `whisper-cli` | no binding at all | the server opens a port on the computer for any program; the command loads the model for each sentence; neither has the microphone |

- **CMake, not the `cc` crate.** On the Mac whisper.cpp prepares about 37 shader files and puts them into the program; its CMake files do that. `build.rs` starts `cmake` itself, so the `cmake` crate is not needed.
- **Options:** static; no tests, examples or server; no OpenMP (its library would have to be shipped), no OpenBLAS, no Core ML (a second model of 1.17 GB), no KleidiAI (fetched while building). No build step may fetch anything.
- **Mac:** Metal, with the shaders as text inside (`GGML_METAL_EMBED_LIBRARY`). They are compiled when the program first runs, so no full Xcode is needed, which this Mac does not have (Command Line Tools only). The first load of a new build takes 6 to 9 s for it, so also after each update; later ones 0.3 s. Opened by the system as an app of its own, it is ready 0.3 s after the press.
- **Windows:** the processor, with AVX2. A processor without it is told so, before any download. **Vulkan is not in the first version:** building it needs the Vulkan SDK, and drivers differ. After the measurements below it is the most useful next step.

**Voice detection:** whisper.cpp's own, with a Silero model in its format. So no `onnxruntime`. It cuts off silence, which is also what stops Whisper from inventing sentences in it.

## Models

Never in the `.dmg` or `.msi`. Sizes and SHA-256 were read from Hugging Face's file list on 2026-12-20 and stand in the program; a file that does not fit is deleted and never opened. Addresses name a fixed revision, not `main`.

`https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/<file>`

| File | Bytes | SHA-256 | |
|---|---|---|---|
| `ggml-large-v3-turbo-q5_0.bin` | 574,041,195 | `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2` | offered as "Good"; the Mac's default until 1.2.0 |
| `ggml-large-v3-turbo-q8_0.bin` | 874,188,075 | `317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1` | **default everywhere since 1.2.0** ("Good and finer"): as good on recordings, a quarter faster on the processor, and clean on the owner's live speech where q5_0 was garbled in parts |
| `ggml-small-q5_1.bin` | 190,085,487 | `ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb` | for a slow laptop, and for English alone |
| `ggml-large-v3-turbo.bin` | 1,624,555,275 | `1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69` | not offered: three times the size |

`https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v6.2.0.bin`, 885,098 bytes, `2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987`.

**Licences:** all MIT: Whisper's models (OpenAI), the converted files (ggerganov/whisper.cpp), Silero (Silero Team) and whisper.cpp with ggml. Their texts go with the program.

**Download:** the system's `curl`, as for [updates](updates.md): https only, a limit on the size, into a `.part` file that can be continued, then the SHA-256, then renamed. The only connection karya-voice ever causes, and only after Install. Hugging Face sees the person's address; the page says so.

### Measured on 2026-12-20

From files, with the Mac's voices for Indian English (Rishi, Aman, Tara) and Hindi (Lekha). **Made voices are easier than people.**

Wrong words in 51 short sentences, differences in spelling counted as wrong. "Hinglish" is five sentences only:

| Model | English (336 words) | Hindi (85) | Hinglish (34) |
|---|---|---|---|
| q5_0 | 1% | 18% | 12% |
| q8_0 | 1% | 18% | 12% |
| small | 3% | **51%** | **65%** |

Time from the end of a part to its text, as it is now, on the owner's Windows laptop (Ryzen 5 7530U, 6 cores, **on battery**):

| Model | Load | English 4.4 s | English 11.6 s | Hindi 3.6 s | Hindi 10.8 s | Hindi 24 s, 2 parts | Memory |
|---|---|---|---|---|---|---|---|
| q5_0 | 0.3 s | 8.6 s | 8.8 s | 8.3 s | 9.2 s | 19.6 s | 0.7 GB |
| **q8_0** | 0.4 s | 6.0 s | 6.5 s | 6.6 s | 7.9 s | 17.5 s | 1.0 GB |
| small | 0.1 s | 2.2 s | 2.5 s | 2.6 s | 3.7 s | 6.2 s | 0.35 GB |

Before it looked at half, q5_0 took 15 to 19 s and q8_0 12 to 14 s for the same parts. The program that CI builds with Microsoft's compiler was no faster than the one from MinGW.

On the Mac with Metal (battery, other work going on, all 30 s looked at): q5_0 0.6 to 1.1 s for a part, load 0.2 to 0.4 s, 0.8 GB; q8_0 0.7 to 1.2 s and 1.1 GB; small 0.2 to 1.1 s and 0.4 GB. At half, parts of 4 to 11 s took 0.3 to 0.8 s with q5_0 while other work ran.

**What follows:** on the Mac the text is there about when the person looks up. **On this Windows laptop it comes 6 to 8 s after each part,** which is usable for dictating a whole question and slow for a word or two. The small model would be quick but is of no use for Hindi. So q8_0 is the default on Windows, and small is offered for English.

**Owner's live check on the Mac (1.2.0 DEV):** with q5_0 live speech came out garbled in parts; with q8_0 both sentences came out clean, only the owner's name was wrong. So q8_0 is the default on both systems for a new install (the owner, 1.2.0). A person who installed before keeps the model chosen then; settings written before an install name the old default without a choice, so a new install with no model on the disk takes the default of today.

**Where:** models and dictionary in `voice/` in the app's data folder, the program in `extensions/karya-voice`. Uninstalling stops the program and removes both and the setting. The microphone's permission on the Mac only the person can take away; the page says where.

## Microphone

No crate: each system has a small C interface that converts to 16 kHz by itself.

| | Mac | Windows |
|---|---|---|
| Interface | Audio Queue (AudioToolbox), by hand | `waveIn` (`winmm`), by hand |
| Instead | `objc2-avf-audio`, not in the lock | WASAPI with `windows` 0.62.2 (in the lock), through COM |
| For both | `cpal` 0.18.2 (Apache-2.0): not in the lock, with its own audio crates, and converting to 16 kHz stays ours | |

### Mac: whose permission?

macOS gives a permission to the *responsible* program, and a program started by an app is normally the app's. So a plain `karya-voice` started by Karya Code would ask for **Karya Code**. Then:

- the app itself would need `NSMicrophoneUsageDescription` and the entitlement `com.apple.security.device.audio-input`, also for everybody without dictation;
- every program that the app starts, a model's commands included, could listen.

Therefore an app bundle of its own, `Karya Voice.app` (`com.ks.code.voice`, for DEV `com.ks.code.voice.dev`), without a Dock icon, started through the system (`open`). It alone has both the text in its `Info.plist`, in English and Hindi, and the entitlement, with the hardened runtime: both are in `crates/ks-code-voice/mac/`, and `scripts/mac/sign-app.sh` takes the entitlements as its third argument. **Karya Code's own `Info.plist` and signature do not change.** The owner's trial showed that a separate app gets the microphone.

It connects to a socket that the app opened in a folder only the person can read. Before anything is said, **both ends prove who they are, in both directions**, as the browser helper does (`door.rs`, a copy of `ks-code-browser/src/link/mac_door.rs`). A socket alone names only the process that used it last, so a program could connect and then become the genuine one. Therefore: the app writes the name of a Mach port of its own on the socket; karya-voice sends the name of its own port there; the app sends a message back. For each message the kernel writes down the sender's audit token, and by it the signature is checked: the right name (`com.ks.code.voice` for `com.ks.code`, `.dev` behind both for DEV) and the certificate that signed the checking end. And the sender has to be the very process at the other end of the socket (`LOCAL_PEERTOKEN`, the same token), so a program in the middle that lets a genuine karya-voice or app speak for it is refused by both. A program signed without a certificate believes nobody; only a DEV one (`.dev`) then takes the right name alone. Inside its app bundle, or signed with a certificate, karya-voice refuses to serve its input and output, where it could not tell who speaks. It still answers `--check` ("karya-voice engine" or "no-engine"), which reads nothing and opens no microphone: the app asks that before it keeps a new program. Windows keeps its own check.

The person is asked at the first use, not at the install, and **before anything is opened** (1.2.0): when the answer is not known yet, karya-voice calls `AVCaptureDevice requestAccessForMediaType:completionHandler:`, reports `asking`, and the line at the field says "Waiting for your yes" until the answer comes. Only after a yes does it open the Audio Queue and report `listening`; a no gives `not_allowed`. Stop and Esc work while it asks. Found on the owner's Mac with the 1.2.0 DEV build: before this, the queue was opened first, which made macOS ask only seconds after "Listening" showed, so the first words were lost; and that queue, opened before the yes, went on giving only silence after the yes, as did every later one of the same karya-voice process, until it was restarted. So no queue is ever opened while the answer is not known, and the yes counts in the program at once, even while the system's status still lags behind it. After "Don't allow" macOS does not ask again: the line then says so and opens the right page of the system's settings. The grant is bound to the bundle id and the certificate, so it should outlive updates **?**; with an ad hoc signature it does not.

### Windows

No question for each program. There is one switch for all desktop apps: Settings, Privacy & security, Microphone, "Let desktop apps access your microphone". The program reads that switch before it listens, and when it is off the line at the field says so and opens `ms-settings:privacy-microphone`.

## Languages

Whisper decides for one language in each 30 s and knows no Hinglish.

| Setting | Told to Whisper |
|---|---|
| English | `en` |
| Hindi | `hi`; gives Devanagari |
| Hinglish | `hi`, with a prompt in mixed text. Common English words mostly come in Latin letters ("इस file को open करो"), some in Devanagari |
| Sanskrit (1.3.0) | `sa`; gives Devanagari. Measured below: on these made voices worse than Hindi, so not advised for Hindi speech |
| Any language (99 languages) (1.3.0) | `auto`: whatever the engine finds for each 30 s, Urdu too; the page says that Hindi may then come in Urdu's script. The words go to the engine in both scripts |
| Automatic (default) | the most likely of English, Hindi and Sanskrit (1.3.0; before, English and Hindi), so that Hindi is never taken for Urdu and written in its script: Urdu's likelihood counts for Hindi, and Sanskrit is taken only when it is more likely than Hindi and Urdu together and than English |

**One language for each stretch, found without the words** (CD-024). Whisper writes one language for all it is given, and the words in the prompt pull it into their script: with "कुमार सुमित, बैकएंड" among the own words, an English sentence followed by a Hindi one came out all in Devanagari. So the language is found first, with no prompt, and the engine is then told only the words written in that language's script: Latin for English, Devanagari for Hindi, both for Hinglish (`languages.rs`). Automatic finds it (English, Hindi or Sanskrit; Sanskrit gets the Devanagari words) for each stretch of a part between its pauses: a quarter second or more much quieter than the speech, the longest first, each stretch at least 2 s, at most six. Neighbours of the same language are joined again and written in one go. Each stretch costs one pass of the engine's encoder more: on the Mac, a part of 4.5 s in two stretches took 0.7 s instead of 0.5 s; on Windows it is not measured **?**. The app's corrections still use all words.

Always the task "transcribe", never "translate". Published tests of the larger large-v3 give about 30% wrong words for mixed Hindi and English speech. **Hinglish will be the weakest part,** and the dictionary repairs words, not sentences.

### Measured on 2026-12-21: Sanskrit in Automatic

Does adding Sanskrit to Automatic cost Hindi or Hinglish anything? 40 made clips, all in `~/aiDevTest/karya-voice/sa-check/` (never a person's voice): 6 English sentences in Rishi, Aman and Tara, 8 Hindi, 6 Hinglish and 8 Sanskrit (verses and simple sentences) in Lekha, the Mac's Hindi voice, 16 kHz. The program of 1.2.0 (`fc447a7`) and of this branch, both with q8_0 on the Mac's graphics chip, the same clips. Wrong words (WER) and wrong letters (CER), spaces and signs left out:

| Run | English (231 words) | Hindi (95) | Hinglish (64) | Sanskrit (47) |
|---|---|---|---|---|
| Automatic, 1.2.0 (English or Hindi) | 1.3% / 0.2% | 15.8% / 10.0% | 18.8% / 17.9% | 89.4% / 31.4% |
| **Automatic, 1.3.0 (English, Hindi or Sanskrit)** | 1.3% / 0.2% | 15.8% / 10.0% | 18.8% / 17.9% | 89.4% / 31.4% |
| Hinglish, 1.2.0 and 1.3.0 | | | 18.8% / 17.9% | |
| Sanskrit, 1.3.0 | | 16.8% / 12.6% | | 89.4% / 43.8% |
| Any language, 1.3.0 | 1.3% / 0.2% | 15.8% / 10.0% | 18.8% / 17.9% | 89.4% / 31.4% |

- **No change for Hindi or Hinglish:** Automatic of 1.3.0 wrote all 40 clips exactly as 1.2.0 did, letter for letter, and so did the four longer and mixed clips of before (`en-hi`, `en-pause-hi`, `mix10`, `hi30`). No clip came out in Urdu's script.
- **Automatic took no Sanskrit clip for Sanskrit:** Lekha reads Sanskrit as Hindi, and the engine hears Hindi. Its Hindi text of a Sanskrit verse is close in letters (31% CER) and far in words (sandhi, endings). Whether a person reciting Sanskrit is found as Sanskrit is not measured **?**.
- **Sanskrit chosen by hand was worse** on these clips (43.8% CER), and one verse came out in Latin letters. So it is offered, and Automatic does not prefer it.
- Made voices are far easier than people; this shows that nothing got worse, not how good Sanskrit is.

## Words

**Prompt.** Only the words in the script of the language found go to the engine (see Languages). Whisper takes at most 224 tokens, and Devanagari needs many for a word. So in this order until it is full: the person's own words from Settings, then the dictionary's words used last, then names as code has them (`loadThreads`, `cargo_toml`) from the last 20 messages of the thread, then the project's name. Made anew at each start of listening, on the app's side, in memory. Everything that looks like a key is left out. Names of files and of the code itself can come later. It stays on the computer.

**Learning.** The app remembers what was put in, and compares it with what the person sends, word by word:

- one to three words changed into one to three others are a correction when at most two in five letters differ ("cargo tommel" to "Cargo.toml"), or when one word became one of the other script ("गिटहब" to "GitHub"). A large letter at the start alone is none;
- the right word goes into the prompt from the first time. The wrong one is **replaced by itself after the same correction twice**, never when it is one of about 60 very common words. The newest correction of a word counts;
- who changes a replacement back removes it;
- nothing is learnt that has four digits or more, an `@`, `//` or a backslash, is longer than 40 letters, or looks like a key. Nothing is learnt in a private thread;
- at most 500 entries; the one unused for longest goes first. The page in Settings shows the person's own words with add and remove (1.2.0); change, remove all and learning off for the learnt ones are not built yet.

**The person's own words** (owner, 1.2.0; the owner's name came out as "Kumasu-mito" and "कुमाद सुमित"). Settings, Extensions, Dictation has a field "Words and names": names and terms, one per line or between commas ("Kumar Sumit, कुमार सुमित, backend, बैकएंड"), and **Add** (or Enter). They go into the same encrypted dictionary as entries without a wrong word; what cannot be a word (the rules above) stays in the field and is named. Below the field each own word is a button that removes it, and with it what was learnt to become it. Nothing learnt is shown there. They:

- stand first in the prompt;
- put right how they are written: "kumar sumit" or "kumarsumit" becomes "Kumar Sumit" (the same letters, more than a large first letter);
- make a correction sure at once: when the person changes heard words into one of them, or into a word of one ("कुमाद" to "कुमार"), the wrong one is replaced by itself from the next dictation, not after two.

A dictionary that does not open is never written over: the page says so and nothing is added.

**A limit:** a person who changes a word to another one that is written almost alike, and means it, twice, teaches a mistake. It shows in the list, and changing it back once removes it.

**Export and import** (1.3.0, CD-123). Settings, Extensions, Dictation has **Export words** and **Import words**. The file is `karya-voice-words.v1.json`, JSON in UTF-8, at most 1 MB:

```json
{
  "format": "karya-voice-words",
  "version": 1,
  "words": ["Karya", "कार्य", "backend"],
  "corrections": [{ "heard": "cargo tommel", "word": "Cargo.toml", "times": 2 }]
}
```

| Field | |
|---|---|
| `format` | always `karya-voice-words`; anything else is not this file |
| `version` | always `1` in this version. A higher one is refused whole, with "update Karya Code first"; a later version may add fields |
| `words` | the person's own words, as strings, in their order |
| `corrections` | what was learnt: `heard` (what the engine wrote), `word` (what it should be), `times` (1 to 1000; 2 and more replace by themselves) |

No other field may stand at the top or in a correction. Never in it: sound, a dictated or sent text, the order of use, a key: the dictionary holds none of them. The file itself is not encrypted, and the page says so; it is written atomically, 0600 on the Mac.

**Import** reads the file (at most 1 MB) and first shows a **dry run** on a copy of the dictionary: *new*, *already there and skipped* (a word that is there, or a correction of a heard word that has one here: this computer's stays), *not valid and left out* (each entry passes the same checks as a typed or learnt one: no key, address, number, sentence, and a correction has to be one that could have been heard), and what does not fit into the 500. Nothing is written before **Import N**. Then the dictionary is opened again, the file taken in, and the whole sealed and written in one atomic write. A dictionary that does not open is never written over: then nothing is imported and the page says so.

**Encrypted:** `voice/words`, sealed whole with the **ledger's key** (XChaCha20-Poly1305) and a mark of its own as associated data, so that it can stand for nothing else and opens with no other ledger. No second entry in the Keychain, so no further question. The program never gets the key: the app opens the dictionary and hands over words. One that does not open is an error, and nothing may be written over it. Limits are those of [encryption](encryption.md): a lost key loses the dictionary, and an older copy of the whole file is not noticed.

## In Settings (1.3.0)

Everything new is in `src/voice_settings.rs`, behind two entry points, so that Settings can be laid out another way:

- `Shell::dictation_settings(body, state, free, l, c, cx) -> Div`: everything of Extensions → Dictation below the card's name, size and switch, for an installed dictation. `state` is the extension's `State` (for the models on the disk), `free` that nothing else is being done on the page. The extension card calls it.
- `wave(&Wave, l, c)`: the waveform; `dictation_line` in `voice_view.rs` calls it.

**Languages:** Automatic (English, Hindi or Sanskrit), English, Hindi, Hinglish, Sanskrit, Any language (99 languages); with the last a line says that Hindi may then come in Urdu's script.

**Waveform** (CD-120): 11 bars, 3 px wide, 3 to 18 px high, the newest level at the right, the outer bars lower. Each `Report::Level` (about ten a second while it listens) moves every bar one to the left; nothing else does, so there is no timer, and none at all while nobody dictates. No crate, nothing at the app's start.

**Chime** (CD-122): two notes a fifth apart, rising at the start and falling at the end, 0.135 s, at most -20 dB, made in `chime.rs` with no sound file. The program plays it through the system's output (Audio Queue on the Mac, `waveOut` on Windows), so the system's volume and mute count. The start's ends before the microphone opens, so the engine never hears it; the end's plays after the microphone closed, beside the rest of the text. Also after Escape; not after an error, nor when the system's question was still open. On unless the person turns it off (`no_chime` in `[voice]`). Never played by a test.

**First-run card** (CD-124): when Settings find that dictation was just installed, `first_run` is set in `[voice]`, and the page shows a card once: the model recommended for this computer (`Model::recommended`: the default, q8_0, everywhere but on a processor with fewer than four threads outside a Mac, which gets the small one with the words "good for English only"), **Use this model** (which downloads it when it is missing), the words field, which may stay empty, and **Done**, which closes it for good. It is never shown at the app's start or outside Settings, and holds nothing personal: the words go into the encrypted dictionary as always.

## Security

1. Listening starts only with the person's press. No model, tool, command, link or server can start it.
2. Sound is in memory only, and wiped after each part. Text and sound are in no log.
3. No network in the program. The app alone downloads, with `curl`.
4. A model file is checked by SHA-256 before it is read for the first time, and its size before each use.
5. What was said is a draft. It is never sent or run by itself.

## Dependencies

**No outside package is added; the owner decides.** The program has `serde`, `serde_json` and `zeroize` (wipes sound from memory), all direct dependencies of the app before; `ks-code-voice-wire` has `serde` and `serde_json` (1.3.0, no new crate in the lock but itself). `Cargo.lock` has only the new member itself. Security, AudioToolbox and `winmm` belong to the systems.

| Name | Version | Licence | In the lock | Size | Why | With none |
|---|---|---|---|---|---|---|
| whisper.cpp with ggml, as sources in `crates/ks-code-voice/engine/` | 1.9.6, commit `96ec4d9823e9d0211944172da35f9f29134af990` | MIT | no | 186 files, 6.6 MB in the tree | the engine | none without a network that does Hindi on both systems |
| `serde`, `serde_json` | as in the lock | MIT or Apache-2.0 | yes, direct | 0 | messages | |

`cc`, `cmake`, `bindgen`, `cpal`, `whisper-rs`, `ort`, `windows` and `objc2` are not needed as direct dependencies. `sha2` is not needed either: `ks-utility` already has the sum of a file. `scripts/licences.mjs` sees crates only, but takes every licence file in a crate's folder: whisper.cpp, ggml and the models stand in `crates/ks-code-voice/LICENCES-engine.txt`.

## Building

| Needed | This Mac | CI |
|---|---|---|
| C and C++ compiler | there (Command Line Tools) | there |
| **CMake** | 4.5.2, unpacked in a folder; `CMAKE` names it | there |
| full Xcode, `metal` | missing, not needed | not needed |
| Ninja, Vulkan SDK, libclang | not needed | not needed |

CMake 4.5.2 (BSD-3-Clause), `cmake-4.5.2-macos-universal.tar.gz` from Kitware's releases on GitHub, with Kitware's own list of checksums. Unpacked into a folder, no installer and no administrator. It is a tool for building and never shipped.

The finished program has 7.4 MB on the Mac and 2.7 MB on Windows (CI). GitHub builds and tests the Windows program in a workflow of its own: `gh workflow run voice.yml --ref <branch>`. Its own download with the suite's signed check; how it is released is open.

## Tests

- **Without the engine, in every CI run:** messages with nonsense in them, the choice of words, learning, sealing, the order of a download (broken off, wrong sum, too large, no space), uninstalling, inserting into the field.
- **With the engine, from a WAV file, no permission needed:** made with the Mac's own voices (Lekha for Hindi, Aman, Rishi and Tara for Indian English), with silence and noise. Errors in words, time and memory for each model. **Made voices are far easier than people:** this proves that it works, not how good it is.
- **The limits:** start of the app with and without it installed, and `karya`.
- **With the person, on each system:** the question, refusing it, speaking in all three ways, another microphone, taking a headset off, and sleep.

## Steps

1. **Done:** the trial on the Mac: an app of its own gets the microphone.
2. **Done:** the parts without the engine; the engine on both systems, measured; the microphones; the link; button and key.
3. **Done:** joined with the page of the [extensions](extensions.md), which installs it and fetches the model; `Karya Voice.app` is packed with its texts and its entitlement.
4. With the person: the permission when Karya Code starts it, refusing it, real voices in all three ways, another microphone, sleep, and whether the permission outlives an update.
5. Packaging and release, each with the owner's yes.

## Open questions for the owner

Approved on 2026-12-20: whisper.cpp in our tree, CMake, the four model files, trying on the laptop.

| Question | Advised |
|---|---|
| 6 to 8 s after each part on the Windows laptop: good enough for a first version? | yes, as dictation is optional; then Vulkan for its graphics chip, which needs a new tool in CI |
| Press to start and stop, or hold? | press; Hold can come later |
| Which key? | Ctrl+Shift+Space on both, if nothing has it; can be changed |
| Send by itself after speaking? | never |
| Automatic language? | yes, between English and Hindi only |
| Hinglish in Latin letters or mixed? | mixed, as Whisper gives it, until measured |
