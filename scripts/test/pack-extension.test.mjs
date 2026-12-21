import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pack } from "../pack-extension.mjs";

test("the packed extension has its own identity as DEV, and nothing that is not for Chrome", () => {
  const dir = mkdtempSync(join(tmpdir(), "ks-code-pack-"));
  try {
    const read = (kind, file) => readFileSync(join(dir, kind, file), "utf8");
    const id = (kind) => createHash("sha256").update(Buffer.from(JSON.parse(read(kind, "manifest.json")).key, "base64")).digest("hex").slice(0, 32).replace(/./g, (c) => String.fromCharCode(97 + parseInt(c, 16)));
    const ours = (file) => JSON.parse(readFileSync(new URL(`../../extensions/chrome/${file}`, import.meta.url), "utf8"));
    for (const [kind, dev, host, known, name] of [["prod", false, "com.ks.code.browser", ours("test/cases.json").extension_id, "Karya Code"], ["dev", true, "com.ks.code.dev.browser", ours("dev.json").id, "Karya Code DEV"]]) {
      pack(join(dir, kind), dev);
      assert.deepEqual(readdirSync(join(dir, kind)).sort(), ["_locales", "manifest.json", "page.js", "policy.js", "reading.js", "rules.js", "session.js", "worker.js"]);
      assert.equal(id(kind), known);
      assert.ok(read(kind, "session.js").includes(`"${host}"`));
      for (const language of ["en", "hi"]) assert.equal(JSON.parse(read(kind, `_locales/${language}/messages.json`)).name.message, name);
    }
    assert.notEqual(id("prod"), id("dev"));
    assert.throws(() => pack(join(dir, "dev"), true), /EEXIST/);
  } finally {
    rmSync(dir, { recursive: true });
  }
});
