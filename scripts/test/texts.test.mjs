import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const texts = (language) => JSON.parse(readFileSync(new URL(`../../lang/${language}.json`, import.meta.url), "utf8"));

// issue: CD-162
test("where a speech model comes from is said without a company's name, and Hindi says इजाज़त", () => {
  const [en, hi] = [texts("en"), texts("hi")];
  for (const [key, text] of [...Object.entries(en), ...Object.entries(hi)]) {
    assert.ok(!/hugging|हगिंग/i.test(text), `${key}: ${text}`);
    assert.ok(!text.includes("अनुमति"), `${key}: ${text}`);
  }
  assert.ok(en["extensions.voice.from"].includes("internet address") && hi["extensions.voice.from"].includes("इंटरनेट पता"));
});
