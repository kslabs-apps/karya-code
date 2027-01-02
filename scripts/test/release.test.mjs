import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { allowed, metadataArgs, notices, TARGETS } from "../licences.mjs";
import { notes } from "../release-notes.mjs";
import { CRATES, setVersion, versionOf } from "../set-version.mjs";

const root = fileURLToPath(new URL("../..", import.meta.url));
const read = (file) => readFileSync(join(root, file), "utf8");

test("only release tags give a version", () => {
  for (const tag of ["v1.2.3", "mac-v1.2.3", "windows-v1.2.3"]) assert.equal(versionOf(tag), "1.2.3");
  for (const tag of ["1.2.3", "v1.2", "v01.2.3", "v1.2.3-dev", "linux-v1.2.3", "", undefined]) assert.throws(() => versionOf(tag), /not a release tag/);
});

test("the version goes into this repository's files, once, with either line ending", () => {
  for (const eol of ["\n", "\r\n"]) {
    const folder = mkdtempSync(join(tmpdir(), "ks-code-version-"));
    try {
      for (const f of ["Cargo.toml", "Cargo.lock"]) writeFileSync(join(folder, f), read(f).replace(/\r?\n/g, eol));
      setVersion("mac-v3.2.1", folder);
      assert.match(readFileSync(join(folder, "Cargo.toml"), "utf8"), /^version = "3\.2\.1"\r?$/m);
      const lock = readFileSync(join(folder, "Cargo.lock"), "utf8").split(/\r?\n/);
      for (const name of CRATES) assert.equal(lock[lock.indexOf(`name = "${name}"`) + 1], 'version = "3.2.1"');
      assert.equal(lock[lock.indexOf('name = "ks-utility"') + 1], 'version = "0.0.0"');
      assert.throws(() => setVersion("v3.2.2", folder), /no placeholder/);
    } finally {
      rmSync(folder, { recursive: true });
    }
  }
});

// issue: CD-161
// A crate of the workspace that kept 0.0.0 makes `cargo build --locked` refuse the lock file after the version is written.
test("every crate of the workspace gets the version", () => {
  const members = JSON.parse(/^members = (\[[^\]]*\])/m.exec(read("Cargo.toml"))[1]);
  const names = members.map((m) => /^name = "([^"]+)"/m.exec(read(join(m, "Cargo.toml")))[1]);
  assert.deepEqual([...CRATES].sort(), names.sort());
});

test("the notes are the tag's section and only its files", () => {
  const log = "# Changelog\r\n\r\n## [Unreleased]\r\n- no\r\n## [macOS 1.1.0] - 2027-01-02\r\n\r\n- new\r\n\r\n## [1.0.0] - 2027-01-01\r\n- first\r\n";
  const mac = notes(log, "mac-v1.1.0");
  assert.ok(mac.startsWith("- new\n\n### Install\n") && mac.includes("ks-code-v1.1.0-macos-arm64.dmg") && !mac.includes(".msi"));
  assert.ok(mac.includes("Every file has a build provenance attestation:"));
  const all = notes(log, "v1.0.0");
  assert.ok(all.startsWith("- first\n") && all.includes("ks-code-v1.0.0-macos-arm64.dmg") && all.includes("ks-code-v1.0.0-windows-x64.msi"));
  assert.throws(() => notes(log, "windows-v1.1.0"), /no section for Windows 1\.1\.0/);

  // Platform tags fall back cleanly to unified ## [X.Y.Z] when platform-specific heading is absent
  const macFallback = notes(log, "mac-v1.0.0");
  assert.ok(macFallback.startsWith("- first\n\n### Install\n") && macFallback.includes("ks-code-v1.0.0-macos-arm64.dmg") && !macFallback.includes(".msi"));
  const winFallback = notes(log, "windows-v1.0.0");
  assert.ok(winFallback.startsWith("- first\n\n### Install\n") && winFallback.includes("ks-code-v1.0.0-windows-x64.msi") && !winFallback.includes(".dmg"));
  const winFallbackOwn = notes(log, "windows-v1.0.0", {
    buildPlace: "own",
    ksUtility: "v0.42.0",
    signing: "Windows: not signed.",
  });
  assert.ok(winFallbackOwn.startsWith("- first\n") && winFallbackOwn.includes("ks-code-v1.0.0-windows-x64.msi") && !winFallbackOwn.includes(".dmg"));
  assert.match(winFallbackOwn, /Built on ks-utility v0\.42\.0\./);

  // Platform-specific heading wins over unified heading when both exist
  const bothLog = "# Changelog\n\n## [Windows 1.2.0] - 2027-01-03\n- win only\n\n## [1.2.0] - 2027-01-03\n- shared\n";
  assert.ok(notes(bothLog, "windows-v1.2.0").startsWith("- win only\n"));
  assert.ok(notes(bothLog, "mac-v1.2.0").startsWith("- shared\n"));

  // Corrections 2 & 3 (06:54): own-way notes omit GitHub attestation, include ks-utility version & signing lines
  const own = notes(log, "v1.0.0", {
    buildPlace: "own",
    ksUtility: "v0.36.0",
    signing: "macOS: signed with the suite's own certificate, not by Apple. Windows: not signed.",
  });
  assert.ok(!own.includes("build provenance attestation"), "own-way notes must not promise GitHub attestation");
  assert.match(own, /Built on ks-utility v0\.36\.0\./);
  assert.ok(own.includes("macOS: signed with the suite's own certificate"));
  assert.ok(own.includes("Built on our own computers, checked with `SHA256SUMS` and its signature (`SHA256SUMS.sig`)."));
});

test("licence expressions", () => {
  for (const good of ["MIT", "MIT/Apache-2.0", "GPL-3.0 OR MIT", "(MIT OR GPL-2.0) AND Unicode-3.0", "Apache-2.0 WITH LLVM-exception OR MIT"]) assert.ok(allowed(good), good);
  for (const bad of [null, "", "GPL-3.0", "MIT AND AGPL-3.0", "MPL-2.0", "(MIT", "MIT MIT", "LGPL-2.1 WITH x", "Custom"]) assert.ok(!allowed(bad), String(bad));
  assert.ok(allowed("MPL-2.0", "MPL-2.0") && !allowed("GPL-3.0", "MPL-2.0"));
});

test("the same names and identities in the app, the macOS app and the Windows installer", () => {
  const places = { "crates/ks-code-cli/src/settings.rs": ["com.ks.code.dev", "Karya Code DEV"], "desktop/mac/make-app.sh": ["com.ks.code.dev", "Karya Code DEV"], "desktop/windows/installer.wxs": ["com.ks.code.dev", "Karya Code DEV"] };
  for (const [file, words] of Object.entries(places)) {
    const text = read(file);
    for (const w of words) {
      assert.ok(text.includes(`"${w}"`) || text.includes(`=${w};`), `${file}: ${w}`);
      const production = w.replace(/[. ]dev$/i, "");
      assert.ok(text.includes(`"${production}"`) || text.includes(`=${production};`), `${file}: ${production}`);
    }
  }
  // With another upgrade code a new version would be installed beside the old one, for good.
  assert.deepEqual([...read("desktop/windows/installer.wxs").matchAll(/UpgradeCode = "([^"]+)"/g)].map((m) => m[1]), ["0EE1F17C-C09C-4ED5-BA52-3FC59244B8E5", "02942D11-6CD0-4963-829D-AB87B40EFA7C"]);
});

test("the app's licence file names what is in the app, and no helper's own program", () => {
  for (const target of Object.values(TARGETS)) {
    const text = notices(target);
    for (const own of ["ks-code 0.0.0", "ks-code-cli 0.0.0", "ks-code-logs 0.0.0", "gpui 0.3.0", "rusqlite "]) assert.ok(text.includes(own), `${target}: ${own} is missing`);
    assert.ok(!text.includes("ks-code-computer"), `${target}: names the computer helper`);
    assert.ok(!/whisper|speech model/i.test(text), `${target}: names the dictation engine`);
    const voice = notices(target, ["ks-code-voice"]);
    assert.ok(/whisper/i.test(voice), `${target}: the dictation helper's own file lost its engine`);
  }
});

// issue: CD-120
test("the app has dictation's wire crate and never its engine", () => {
  const packages = read("Cargo.lock").split(/\r?\n\[\[package\]\]\r?\n/);
  const of = (name) => packages.find((p) => p.startsWith(`name = "${name}"\n`) || p.startsWith(`name = "${name}"\r\n`));
  const needs = (name) => [...(of(name)?.match(/dependencies = \[([^\]]*)\]/)?.[1] ?? "").matchAll(/"([^" ]+)[^"]*"/g)].map((m) => m[1]);
  for (const name of ["ks-code", "ks-code-cli"]) {
    assert.ok(needs(name).includes("ks-code-voice-wire"), `${name} has the wire crate`);
    assert.ok(!needs(name).includes("ks-code-voice"), `${name} has the engine's crate`);
  }
  assert.deepEqual(needs("ks-code-voice-wire").sort(), ["serde", "serde_json"], "the wire crate stays thin");
});

const jobBlock = (yaml, name) => {
  const match = yaml.match(new RegExp(`^  ${name}:\\r?\\n([\\s\\S]*?)(?=^  [a-z][\\w-]*:\\r?\\n|(?![\\s\\S]))`, "m"));
  assert.ok(match, `missing job ${name}`);
  return match[1];
};

// Spec 12 §3e / D88: release-proofs gate replaces test jobs; package jobs run on macos-15/windows-2025 with a strict publish gate.
test("release workflow uses release-proofs gate (3e/D88), omits test jobs, and keeps parallel package jobs", () => {
  const wf = read(".github/workflows/release.yml");
  assert.ok(!/self-hosted/i.test(wf), "no self-hosted runners");
  assert.ok(!wf.includes("KS_RELEASE_RUNNERS"), "no KS_RELEASE_RUNNERS toggle");
  assert.ok(!wf.includes("sccache"), "no sccache");

  for (const oldJob of ["mac", "windows", "test-mac", "test-windows"]) {
    assert.ok(!new RegExp(`^  ${oldJob}:`, "m").test(wf), `job ${oldJob} should be removed`);
  }

  const proofs = jobBlock(wf, "proofs");
  assert.match(proofs, /^    needs: version$/m, "proofs must depend on version");
  assert.ok(proofs.includes("uses: kslabs-apps/ks-core/.github/workflows/release-proofs.yml@release"), "proofs must call shared release-proofs workflow");
  assert.ok(proofs.includes('platforms: "mac windows"'), "proofs must require mac windows");
  assert.ok(!/secrets\./.test(proofs), "proofs must not reference any secrets");
  assert.ok(!/^\s+environment:/m.test(proofs), "proofs must not enter an environment");

  const expected = {
    "package-mac": "macos-15",
    "package-windows": "windows-2025",
  };
  for (const [name, runner] of Object.entries(expected)) {
    const body = jobBlock(wf, name);
    const wantedNeeds = name === "package-mac" ? /^    needs: \[version, proofs\]$/m : /^    needs: \[version, approve, proofs\]$/m;
    assert.match(body, wantedNeeds, `${name} must depend on proofs (${name === "package-mac" ? "[version, proofs]" : "[version, approve, proofs]"})`);
    assert.match(body, new RegExp(`^    runs-on: ${runner}$`, "m"), `${name} must run on ${runner}`);
    assert.ok(body.includes("github.event_name == 'push' || github.event_name == 'workflow_dispatch'"), `${name} must keep allowlist event guard`);
    if (name === "package-windows") {
      assert.ok(body.includes("needs.proofs.result == 'success'"), "package-windows must require proofs success");
    }
  }

  const publish = jobBlock(wf, "publish");
  assert.match(publish, /^    needs: \[version, approve, proofs, package-mac, package-windows\]$/m, "publish must depend on version, approve, proofs, and package jobs");
  for (const check of [
    "needs.version.result == 'success'",
    "needs.approve.result == 'success'",
    "needs.proofs.result == 'success'",
    "needs.version.outputs.platform == 'windows' || needs.package-mac.result == 'success'",
    "needs.version.outputs.platform == 'mac' || needs.package-windows.result == 'success'",
  ]) {
    assert.ok(publish.includes(check), `publish gate must check: ${check}`);
  }
  assert.ok(publish.includes("needs.package-mac.outputs.verified"), "publish must use package-mac verified output");
  assert.ok(publish.includes("needs.package-windows.outputs.verified"), "publish must use package-windows verified output");
  assert.ok(publish.includes("needs.package-mac.outputs.archives"), "publish must use package-mac archives output");
  assert.ok(publish.includes("needs.package-windows.outputs.archives"), "publish must use package-windows archives output");
  assert.ok(!/needs\.(mac|windows|test-mac|test-windows)\./.test(publish), "publish must not reference old or removed test jobs");
});

test("licences metadataArgs filters by platform for notices and stays unfiltered for check", () => {
  assert.deepEqual(metadataArgs(), ["metadata", "--locked", "--format-version", "1"]);
  assert.deepEqual(metadataArgs(TARGETS.windows), ["metadata", "--locked", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"]);
  assert.deepEqual(metadataArgs(TARGETS.macos), ["metadata", "--locked", "--format-version", "1", "--filter-platform", "aarch64-apple-darwin"]);
});

// Spec 23 §4a: KS_BUILD_PLACE defaults to own; setting github runs hosted package jobs, while own skips them, runs verify-windows-own, and uses publish-own.
test("release workflow supports KS_BUILD_PLACE own (default) and github", () => {
  const wf = read(".github/workflows/release.yml");
  for (const name of ["package-mac", "package-windows"]) {
    const body = jobBlock(wf, name);
    assert.ok(body.includes("(vars.KS_BUILD_PLACE || 'own') != 'own'"), `${name} must skip when KS_BUILD_PLACE == 'own'`);
  }
  const publish = jobBlock(wf, "publish");
  assert.ok(publish.includes("(vars.KS_BUILD_PLACE || 'own') != 'own'"), "publish must run only for github build place");
  assert.ok(!/build-place:/m.test(publish), "ks-core v0.36.0 publish workflow does not take build-place input");

  const fetchDraftOwn = jobBlock(wf, "fetch-draft-own");
  assert.match(fetchDraftOwn, /^    runs-on: ubuntu-24\.04$/m, "fetch-draft-own must run on ubuntu-24.04");
  assert.match(fetchDraftOwn, /^      contents: write$/m, "fetch-draft-own needs contents: write to see draft releases");
  assert.ok(!/secrets\./.test(fetchDraftOwn), "fetch-draft-own must not hold secrets");
  assert.ok(!/^\s+environment:/m.test(fetchDraftOwn), "fetch-draft-own must not enter production environment");
  assert.ok(fetchDraftOwn.includes("node scripts/release-build.mjs verify-draft"), "fetch-draft-own must verify draft & release-files status");
  assert.ok(fetchDraftOwn.includes("name: own-draft-files"), "fetch-draft-own must upload own-draft-files artifact");

  const verifyWinOwn = jobBlock(wf, "verify-windows-own");
  assert.match(verifyWinOwn, /^    needs: \[version, approve, proofs, fetch-draft-own\]$/m, "verify-windows-own must wait for fetch-draft-own");
  assert.match(verifyWinOwn, /^    runs-on: windows-2025$/m, "verify-windows-own must run on clean windows-2025 runner");
  assert.match(verifyWinOwn, /^      contents: read$/m, "verify-windows-own must stay contents: read");
  assert.ok(!/contents:\s*write/.test(verifyWinOwn), "verify-windows-own must NOT hold contents: write");
  assert.ok(!/secrets\./.test(verifyWinOwn), "verify-windows-own must not hold secrets");
  assert.ok(!/^\s+environment:/m.test(verifyWinOwn), "verify-windows-own must not enter production environment");
  assert.ok(verifyWinOwn.includes("name: own-draft-files"), "verify-windows-own must download own-draft-files artifact");
  assert.ok(verifyWinOwn.includes("node scripts/release-build.mjs verify-draft"), "verify-windows-own must re-verify draft & release-files status");
  assert.ok(verifyWinOwn.includes("desktop/windows/test-installer.sh"), "verify-windows-own must install, check, and uninstall prod MSI");
  assert.ok(verifyWinOwn.includes("kslabs-apps/ks-core/.github/actions/verify-installer@release"), "verify-windows-own must run verify-installer");

  const publishOwn = jobBlock(wf, "publish-own");
  assert.match(publishOwn, /^    needs: \[version, approve, proofs, fetch-draft-own, verify-windows-own\]$/m, "publish-own must wait for fetch-draft-own and verify-windows-own");
  assert.match(publishOwn, /^    environment: production$/m, "publish-own must run in environment production");
  assert.ok(publishOwn.includes("(vars.KS_BUILD_PLACE || 'own') == 'own'"), "publish-own must run only when KS_BUILD_PLACE == 'own'");
  assert.ok(publishOwn.includes("fetch-depth: 0"), "publish-own must fetch full history for same-tree parent lookup");
  assert.ok(publishOwn.includes("node scripts/release-build.mjs verify-draft"), "publish-own must verify draft files");
  assert.ok(publishOwn.includes("release-verify.mjs published"), "publish-own must run published check");
  assert.ok(publishOwn.includes('release-verify.mjs published \\\n            --dir "$RUNNER_TEMP/own-verify"') || publishOwn.includes('release-verify.mjs published --dir "$RUNNER_TEMP/own-verify"'), "publish-own published check must pass --dir");
  assert.ok(publishOwn.includes("release-verify.mjs updater"), "publish-own must run updater check");
  assert.ok(publishOwn.includes("release-verify.mjs baseline"), "publish-own must attach download-baseline.json");
  assert.ok(publishOwn.includes('--own') && publishOwn.includes('--ks-utility "$KS_UTILITY"'), "publish-own must write own-way notes with ks-utility version");
  assert.ok(publishOwn.includes("KS_SITE_DISPATCH_TOKEN"), "publish-own must notify site (D95)");
  const signStep = publishOwn.slice(publishOwn.indexOf("- name: Sign SHA256SUMS"), publishOwn.indexOf("- name: Attach signature"));
  assert.ok(signStep.includes("KS_UPDATE_KEY"), "signing step must hold KS_UPDATE_KEY");
  assert.ok(!/GH_TOKEN|github\.token/.test(signStep), "signing step must not hold GH_TOKEN");
});

// Spec 12 §3f: retry-dropped.yml caller watches completed non-success Release runs with no secrets.
test("retry-dropped.yml matches ks-core caller template", () => {
  const wf = read(".github/workflows/retry-dropped.yml");
  assert.match(wf, /workflow_run:/);
  assert.match(wf, /workflows: \["Release"\]/);
  assert.match(wf, /types: \[completed\]/);
  assert.match(wf, /actions: write/);
  assert.match(wf, /checks: read/);
  assert.match(wf, /contents: read/);
  assert.match(wf, /github\.event\.workflow_run\.conclusion != 'success'/);
  assert.match(wf, /uses: kslabs-apps\/ks-core\/\.github\/workflows\/retry-dropped\.yml@release/);
  assert.ok(!/secrets\.|secrets:\s*inherit/.test(wf), "retry-dropped.yml must not pass secrets");
  assert.ok(!/actions\/checkout/.test(wf), "retry-dropped.yml must not check out the app repo");
});
