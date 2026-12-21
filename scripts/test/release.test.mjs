import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { allowed, notices, TARGETS } from "../licences.mjs";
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
  const all = notes(log, "v1.0.0");
  assert.ok(all.startsWith("- first\n") && all.includes("ks-code-v1.0.0-macos-arm64.dmg") && all.includes("ks-code-v1.0.0-windows-x64.msi"));
  assert.throws(() => notes(log, "windows-v1.1.0"), /no section for Windows 1\.1\.0/);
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
