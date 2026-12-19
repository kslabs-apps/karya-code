import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { DEV_WORDS, look, nameProblem, product, SELFTEST_WORDS } from "../check-production.mjs";

test("DEV words are found in a program's bytes", () => {
  const program = (text) => Buffer.concat([Buffer.from([0, 255, 254]), Buffer.from(text), Buffer.from([0, 128])]);
  assert.deepEqual(look(program("com.ks.code")), { dev: [], ours: true, runtime: false });
  assert.deepEqual(look(program("something else")), { dev: [], ours: false, runtime: false });
  assert.ok(look(program("com.ks.code VCRUNTIME140.dll")).runtime);
  for (const word of DEV_WORDS) assert.ok(look(program(`com.ks.code ${word}`)).dev.includes(word), word);
});

// issue: CD-009
test("the command needs no self-test to be a DEV program, the app does", () => {
  const dir = mkdtempSync(join(tmpdir(), "ks-code-check-"));
  const file = join(dir, "program");
  const passes = (how, words) => {
    writeFileSync(file, words.join(" "));
    return spawnSync(process.execPath, ["scripts/check-production.mjs", ...how, file]).status === 0;
  };
  const command = DEV_WORDS.filter((w) => !SELFTEST_WORDS.includes(w));
  assert.ok(passes(["--dev"], DEV_WORDS) && !passes(["--dev"], command));
  assert.ok(passes(["--dev-command"], command) && !passes(["--dev-command"], command.slice(1)));
  assert.ok(passes([], ["com.ks.code"]) && !passes([], command));
  rmSync(dir, { recursive: true });
});

// issue: CD-011
test("only the app has the product's name", () => {
  const resource = (name) => Buffer.concat([Buffer.from("MZ"), Buffer.from(`ProductName\0\0${name}\0\0ProductVersion\0`, "utf16le")]);
  assert.equal(product(resource("Karya Code command")), "Karya Code command");
  assert.equal(product(Buffer.from("no resource")), "");
  for (const name of ["Karya Code", "Karya Code DEV"]) {
    assert.equal(nameProblem([name, `${name} command`, ""]), "");
    assert.notEqual(nameProblem([name, name, ""]), "");
  }
  assert.notEqual(nameProblem(["", "Karya Code command"]), "");
});
