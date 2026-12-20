import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { IN_A_RELEASE, archiveName, isVariant, tar } from "../pack-archives.mjs";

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
  // What a release has, the app says too: the cards of the others have no Install.
  assert.deepEqual(IN_A_RELEASE, { macos: ["browser"], windows: ["browser"] });
  assert.ok(app.includes("DEV || self == Kind::Browser"));
});

test("a browser program is packed only as the variant it is, and not at all when it names neither", () => {
  const dev = JSON.parse(read("extensions/chrome/dev.json")).id;
  const released = JSON.parse(read("extensions/chrome/test/cases.json")).extension_id;
  for (const [held, asDev, asReleased] of [[dev, true, false], [released, false, true], ["", false, false], [dev + released, false, false]]) {
    const built = Buffer.from(`\0${held}\0`);
    assert.deepEqual([isVariant(built, true), isVariant(built, false)], [asDev, asReleased]);
  }
});
