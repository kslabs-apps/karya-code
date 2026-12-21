import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { hasCard, patternOf, refuseClick, refuseField, refusePage, refuseSite, siteOf } from "../policy.js";
import rules from "../rules.js";
import { HOST } from "../session.js";

const read = (file) => readFileSync(new URL(file, import.meta.url), "utf8");
const cases = JSON.parse(read("cases.json"));
const manifest = JSON.parse(read("../manifest.json"));

test("the cases that the program is tested with too", () => {
  for (const [url, site] of cases.sites) assert.equal(siteOf(url), site, url);
  const all = (check, refused, others) => {
    for (const c of refused) assert.equal(check(c), true, JSON.stringify(c));
    for (const c of others) assert.equal(check(c), false, JSON.stringify(c));
  };
  all((s) => refuseSite(rules, s), cases.refused_sites, cases.other_sites);
  all((u) => refusePage(rules, u), cases.refused_pages, cases.other_pages);
  all((f) => refuseField(rules, f), cases.refused_fields, cases.other_fields);
  all((l) => refuseClick(rules, l), cases.refused_clicks, cases.other_clicks);
  all(hasCard, cases.cards, cases.no_cards);
  // Where our own reading gives a site, Chrome's gives the same.
  for (const [url, site] of cases.sites) if (site) assert.equal(new URL(url).origin, site);
});

test("the manifest asks for no site, and has the ID that the program knows", () => {
  assert.deepEqual(manifest.permissions, ["activeTab", "nativeMessaging", "scripting", "tabGroups"]);
  for (const none of ["host_permissions", "content_scripts", "externally_connectable", "web_accessible_resources", "optional_permissions"]) assert.ok(!(none in manifest), none);
  assert.ok(!JSON.stringify(manifest.optional_host_permissions).includes("<all_urls>"));
  assert.equal(manifest.incognito, "not_allowed");
  const id = createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex").slice(0, 32).replace(/./g, (c) => String.fromCharCode(97 + parseInt(c, 16)));
  assert.equal(id, cases.extension_id);
  const program = read("../../../crates/ks-code-browser/src/lib.rs");
  assert.ok(/HOST_NAME: &str = .*/.exec(program)[0].includes(`else { "${HOST}" }`));
});

test("the site pattern has no port, as Chrome's permission has none", () => assert.equal(patternOf("http://localhost:3000"), "http://localhost/*"));

test("both languages have every text that is used", () => {
  const [en, hi] = ["en", "hi"].map((l) => Object.keys(JSON.parse(read(`../_locales/${l}/messages.json`))));
  assert.deepEqual(en, hi);
  const used = [read("../session.js"), read("../reading.js")].join("").matchAll(/"((?:person|bar)(?:_[a-z]+)?|action|away|busy|not_connected|refused|stop)"/g);
  for (const [, key] of used) assert.ok(en.includes(key), key);
});
