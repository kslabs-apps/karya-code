import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { DEV_ID, DEV_KEY, IN_A_RELEASE, archiveName, chromeFiles, tar } from "../pack-extensions.mjs";

const read = (file) => readFileSync(fileURLToPath(new URL(`../../${file}`, import.meta.url)), "utf8");

test("the DEV extension has its own key, name and program, and the released one is as it is written", () => {
  const id = createHash("sha256").update(Buffer.from(DEV_KEY, "base64")).digest("hex").slice(0, 32).replace(/./g, (c) => String.fromCharCode(97 + parseInt(c, 16)));
  assert.equal(id, DEV_ID);
  const program = read("crates/ks-code-browser/src/lib.rs");
  assert.ok(program.includes(`"${DEV_ID}"`) && program.includes('"com.ks.code.browser.dev"'));
  const [dev, prod] = [chromeFiles(true), chromeFiles(false)];
  assert.deepEqual([...dev.keys()], [...prod.keys()]);
  assert.ok(![...prod.keys()].some((f) => f.startsWith("test")));
  assert.equal(prod.get("manifest.json").toString(), read("extensions/chrome/manifest.json"));
  assert.equal(JSON.parse(dev.get("manifest.json")).key, DEV_KEY);
  assert.ok(dev.get("session.js").includes('HOST = "com.ks.code.browser.dev"') && prod.get("session.js").includes('HOST = "com.ks.code.browser"'));
  for (const l of ["en", "hi"]) assert.equal(JSON.parse(dev.get(`_locales/${l}/messages.json`)).name.message, "Karya Code DEV");
});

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
  for (const names of Object.values(IN_A_RELEASE)) assert.ok(names.every((n) => ["browser", "computer", "voice"].includes(n)));
});
