import assert from "node:assert/strict";
import { test } from "node:test";
import { DEV_WORDS, look } from "../check-production.mjs";

test("DEV words are found in a program's bytes", () => {
  const program = (text) => Buffer.concat([Buffer.from([0, 255, 254]), Buffer.from(text), Buffer.from([0, 128])]);
  assert.deepEqual(look(program("com.ks.code")), { dev: [], ours: true, runtime: false });
  assert.deepEqual(look(program("something else")), { dev: [], ours: false, runtime: false });
  assert.ok(look(program("com.ks.code VCRUNTIME140.dll")).runtime);
  for (const word of DEV_WORDS) assert.ok(look(program(`com.ks.code ${word}`)).dev.includes(word), word);
});
