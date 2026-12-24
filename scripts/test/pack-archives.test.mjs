import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { IN_A_RELEASE, archiveName, isVariant, pack, tar } from "../pack-archives.mjs";

const read = (file) => readFileSync(fileURLToPath(new URL(`../../${file}`, import.meta.url)), "utf8");

test("an archive is a plain tar that other programs read too", { skip: process.platform === "win32" }, () => {
  const folder = mkdtempSync(join(tmpdir(), "ks-code-tar-"));
  try {
    writeFileSync(join(folder, "a.tar"), tar([["a b", null], ["a b/run", Buffer.alloc(700, 1), true], ["c.json", Buffer.from("{}"), false]]));
    const listed = execFileSync("tar", ["-tvf", join(folder, "a.tar")], { encoding: "utf8" }).trim().split("\n");
    assert.match(listed[0], /^drwxr-xr-x .* a b\/$/);
    assert.match(listed[1], /^-rwxr-xr-x .* 700 .* a b\/run$/);
    assert.match(listed[2], /^-rw-r--r-- .* 2 .* c\.json$/);
  } finally {
    rmSync(folder, { recursive: true });
  }
});

test("the app asks for the names that are packed", () => {
  assert.equal(archiveName("browser", false, "1.2.3", "macos"), "karya-browser-v1.2.3-macos-arm64.tar");
  assert.equal(archiveName("voice", true, "1.2.3", "windows"), "karya-voice-dev-v1.2.3-windows-x64.tar");
  const app = read("src/extensions.rs");
  assert.ok(app.includes('"karya-{}{}-v{version}-{system}.tar"') && app.includes('"macos-arm64"') && app.includes('"windows-x64"'));
});

// The two lists in src/extensions.rs are the one place. This names what else has to follow them.
test("what a release has, the app, the changelog and the spec say alike", () => {
  const [mac, windows] = ["ON_THE_MAC", "ON_WINDOWS"].map((line) => {
    const [, list] = new RegExp(`^pub const ${line}: &\\[Kind\\] = &\\[(.*)\\];$`, "m").exec(read("src/extensions.rs"));
    return [...list.matchAll(/Kind::(\w+)/g)].map(([, kind]) => kind.toLowerCase());
  });
  assert.deepEqual(IN_A_RELEASE, { macos: mac, windows });
  assert.ok(read("src/extensions.rs").includes("DEV || if cfg!(windows) { ON_WINDOWS } else { ON_THE_MAC }.contains(&self)"));
  const news = read("CHANGELOG.md");
  const newest = news.split(/^## /m)[1];
  for (const [kind, name] of [["browser", "browser helper"], ["computer", "computer helper"], ["voice", "dictation"], ["connected", "connected computers"]]) {
    const [onMac, onWindows] = [mac.includes(kind), windows.includes(kind)];
    const line = newest.split("\n").find((l) => l.toLowerCase().includes(name));
    if (line) {
      assert.ok(onMac || onWindows, `CHANGELOG.md promises the ${name}`);
      assert.equal(line.includes("for now only on the Mac"), onMac && !onWindows, `CHANGELOG.md, ${name}`);
    }
    if (onMac || onWindows) assert.ok(news.toLowerCase().includes(name), `CHANGELOG.md does not name the ${name}`);
  }
  const spec = read("specs/extensions.md");
  assert.ok(spec.includes(`On the Mac: ${mac.join(", ") || "none"}. On Windows: ${windows.join(", ") || "none"}.`), "specs/extensions.md, Packing and releasing");
  assert.equal(spec.includes("No build writes it yet"), !windows.includes("browser"), "specs/extensions.md, DEV builds");
});

test("a release that offers nothing packs nothing, and that is no error", () => {
  const folder = mkdtempSync(join(tmpdir(), "ks-code-none-"));
  try {
    assert.deepEqual(pack({ dev: false, system: "windows", out: folder, version: "1.2.3", only: [] }), []);
    for (const system of ["macos", "windows"].filter((s) => IN_A_RELEASE[s].length === 0)) {
      const script = fileURLToPath(new URL("../pack-archives.mjs", import.meta.url));
      assert.equal(execFileSync(process.execPath, [script, "prod", system, folder], { encoding: "utf8", stdio: "pipe" }), "\n");
    }
    assert.deepEqual(readdirSync(folder), []);
  } finally {
    rmSync(folder, { recursive: true });
  }
});

test("nothing is compiled while the signing key is there", () => {
  const workflow = read(".github/workflows/release.yml");
  const [from, to] = ["scripts/mac/import-cert.sh", "scripts/mac/remove-keychain.sh"].map((s) => workflow.indexOf(`run: sh ${s}`));
  assert.ok(from > 0 && to > from);
  assert.doesNotMatch(workflow.slice(from, to), /cargo (build|test|run|install)|make-app\.sh/);
  // Packing runs there. It compiles nothing, and the script for Karya Computer gets a program that is built.
  const pack = read("scripts/pack-archives.mjs");
  assert.match(pack, /"scripts\/mac\/make-computer-app\.sh", folder, dev \? "dev" : "release", sign, join\(programs, program\)\)/);
  assert.doesNotMatch(pack.replace(/^\s*(\/\/|\*).*$/gm, ""), /"cargo"/);
  assert.match(read("scripts/mac/make-computer-app.sh"), /^\[ -n "\$BUILT" \] \|\| cargo build .*$/m);
  assert.equal(read("scripts/mac/make-computer-app.sh").match(/^.*cargo build.*$/gm).length, 1);
});

test("a green run of ci.yml means that everything was tested", () => {
  const ci = read(".github/workflows/ci.yml");
  assert.doesNotMatch(ci, /inputs/);
  const jobIfs = ci.match(/^    if:.*$/gm) ?? [];
  assert.deepEqual(jobIfs, ["    if: github.event_name == 'workflow_dispatch'", "    if: always()"]);
});

test("a browser program is packed only as the variant it is, and not at all when it names neither", () => {
  const dev = JSON.parse(read("extensions/chrome/dev.json")).id;
  const released = JSON.parse(read("extensions/chrome/test/cases.json")).extension_id;
  for (const [held, asDev, asReleased] of [[dev, true, false], [released, false, true], ["", false, false], [dev + released, false, false]]) {
    const built = Buffer.from(`\0${held}\0`);
    assert.deepEqual([isVariant(built, true), isVariant(built, false)], [asDev, asReleased]);
  }
});
