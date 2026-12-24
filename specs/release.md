---
type: Playbook
title: Building and releasing
description: CI, the macOS disk image, the Windows installer, the release workflow, and what of it has never run.
tags: [release, ci, macos, windows, installer]
---

# Building and releasing

**Nothing is released, and the release workflow has never run.** Before the first release: one start by hand of a DEV build on each system, for the real key store ([encryption](encryption.md)), ks-utility's signed updater (`ks-suite-check.json` says why it is missing), a model provider, and a dated section in `CHANGELOG.md`.

| Workflow | When | What |
|---|---|---|
| `ci.yml` | pull requests, `main` | Windows only: suite rules, language files, licences, tests and clippy with and without the DEV parts. It makes no app. By hand: macOS too. It has no smaller run: `release.yml` takes a green one for a full test |
| `voice.yml` | by hand | [karya-voice](karya-voice.md) with its engine for Windows, kept for a week |
| `ks-utility-bump.yml` | a new ks-utility, daily | moves the pin on the branch `feat/ks-utility`. Runs only what needs no window system, on Linux; the pull request's CI tests the app |
| `release.yml` | a tag, or by hand as a rehearsal | ks-utility's shared checks, a fast `proofs` gate (`ci-pass` + `device-round`), approval and publishing around our two package jobs. A tag builds each production file once; no test suite runs inside `release.yml`. Post-build signing, installer, and size (`specs/size-budgets.json`) checks still run |

## Release proofs (D82)

`release.yml` never re-runs the full test suite. Before `approve`, `package-mac`, `package-windows`, or `publish` run, the `proofs` job (`scripts/check-release-proofs.mjs`) checks:

1. **`ci-pass`:** a successful `ci.yml` run (`pull_request`, `push`, or `workflow_dispatch`) whose tree matches the target commit (or the latest code commit when only `specs/**`, `docs/**`, or `*.md` changed since) with a passing `ci-pass` job.
2. **`device-round`:** a passing commit status with `context=device-round` on the target or code commit, matching the tree prefix when `tree=<hex>` is present and covering each requested platform (`mac`, `windows`).

DEV rehearsals (`variant=dev`) skip these production proofs with a notice. Record a device round with:

```sh
node scripts/record-device-round.mjs --sha <commit> --mac pass --windows pass
```

No pull request waits for a hosted Mac: `scripts/prepush.sh` runs the same checks on the developer's Mac.

## Tags and files

`vX.Y.Z` is both systems, `mac-vX.Y.Z` and `windows-vX.Y.Z` are one. The repository keeps `0.0.0`; `scripts/set-version.mjs` writes the tag's version into `Cargo.toml` and `Cargo.lock`, and everything else reads it from there.

| System | File | Made by |
|---|---|---|
| macOS | `ks-code-v<version>-macos-arm64.dmg` | `desktop/mac/make-app.sh`, `scripts/mac/sign-app.sh`, `desktop/mac/make-dmg.sh` |
| Windows | `ks-code-v<version>-windows-x64.msi` | `desktop/windows/make-msi.sh` with WiX 3, which GitHub's Windows image has |
| both | `karya-<name>-v<version>-….tar`, the [optional programs](extensions.md#packing-and-releasing) | `scripts/pack-archives.mjs` |

- The installer is for one user, without administrator rights and without questions. Its few texts come from Windows, in the person's language. A new version replaces the old one by the upgrade code, which never changes.
- The app needs no Visual C++ runtime: it is compiled in (`.cargo/config.toml`), and `scripts/check-production.mjs` refuses a program that asks for it.
- `make-app.sh` and `make-msi.sh` refuse a program that is not the variant they are told to pack, so a program with the self-test cannot become a production file.
- macOS builds are signed with the suite's own certificate, not by Apple; Windows builds are not signed.

## Checked so far

On macOS, for both variants: the app and the disk image are made, signed ad hoc and verified; ks-utility's `release-verify.mjs` accepts the identity of the production image, and the self-test passes from the DEV image. The Windows resource file (icon, name, version) is read back correctly by GNU `windres`.

On GitHub's Windows computer (2026-12-17): the suite rules, all tests and clippy of both variants, and the release build of the DEV program. A second run opened a real window on a usable graphics adapter and passed the self-test up to `languages`; it stopped at `window-resized` because of CD-003, so nothing after that has run.

On the Windows test laptop (2026-12-19): DEV installers made with WiX 3.14.1 from a program cross-built on the Mac, with the same `installer.wxs`. Installing, the Start menu, `karya-dev` by name, a link with the app closed and open, the upgrade to a newer version, the refusal of an older one and uninstalling all work; the chats stay and the `PATH` is as before ([progress](progress.md)). When another installation is running, Windows Installer answers 1618 and changes nothing: try again later.

**Never run:** the release and bump workflows, `make-msi.sh` with the program the Microsoft tools make, the certificate signing, and the start check of the production app (it would have taken the focus of the Mac it was made on).

## The window on Windows

Looked at on the Windows test laptop on 2026-12-19 ([progress](progress.md)). Before that, from the Mac, a DEV program was linked with the GNU tools and looked at, and gpui 0.3.0's source was read:

- It holds gpui's manifest (sharp text on every display, common controls 6, without which it would not start because of `TaskDialogIndirect`).
- gpui draws with Direct3D 11 on the first adapter that works, at least feature level 10.1. Without one gpui panics; the app then says why ([window](shell.md)) and ends as failed. A computer without a graphics card has Microsoft's software adapter, which should do; GitHub's computer has an adapter that works. gpui has no switch for software drawing.
- The shaders are compiled by the Windows SDK's `fxc.exe`, so a release can only be built on Windows.
- `icuuc.dll` is part of Windows 10 1903 and later.
- Size and place are measured and set with the same frame, so the window should not grow with every start, as it would on macOS without the correction in `place.rs`.
- A hidden window has no size or place there, so the self-test shows it, without the focus ([self-test](self-test.md)).

Unproven: that it comes back at its place on displays with different scaling, and works with Narrator and a Hindi input method.
