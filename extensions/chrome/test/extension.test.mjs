import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { hasCard, patternOf, refuseClick, refuseField, refusePage, refuseSite, siteOf } from "../policy.js";
import rules from "../rules.js";
import { HOST, serve } from "../session.js";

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
  assert.deepEqual(manifest.permissions, ["activeTab", "nativeMessaging"]);
  for (const none of ["host_permissions", "content_scripts", "externally_connectable", "web_accessible_resources", "optional_permissions"]) assert.ok(!(none in manifest), none);
  assert.ok(!JSON.stringify(manifest.optional_host_permissions).includes("<all_urls>"));
  assert.equal(manifest.incognito, "not_allowed");
  const id = createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex").slice(0, 32).replace(/./g, (c) => String.fromCharCode(97 + parseInt(c, 16)));
  assert.equal(id, cases.extension_id);
  const program = read("../../../crates/ks-code-browser/src/lib.rs");
  assert.ok(program.includes(`HOST_NAME: &str = "${HOST}"`));
});

test("both languages have every text that is used", () => {
  const [en, hi] = ["en", "hi"].map((l) => Object.keys(JSON.parse(read(`../_locales/${l}/messages.json`))));
  assert.deepEqual(en, hi);
  for (const key of ["action", "stop", "refused", "not_connected"]) assert.ok(en.includes(key));
});

/** As much of Chrome as the worker uses. */
function fake({ yes = true, open = {} } = {}) {
  const listeners = {};
  const on = (name) => ({ addListener: (f) => (listeners[name] = f) });
  const seen = { asked: [], ports: [], badge: {} };
  const chrome = {
    action: { onClicked: on("click"), setBadgeText: async ({ tabId, text }) => void (seen.badge[tabId] = text), setTitle: async () => {} },
    i18n: { getMessage: (k) => k },
    tabs: { onRemoved: on("removed"), onUpdated: on("updated"), get: async (id) => open[id] ?? Promise.reject(new Error("no tab")) },
    permissions: { onRemoved: on("taken"), request: async ({ origins }) => (seen.asked.push(...origins), yes) },
    runtime: {
      connectNative(name) {
        const port = { name, said: [], open: true, onMessage: { addListener: (f) => (port.hear = f) }, onDisconnect: { addListener: (f) => (port.end = f) }, postMessage: (m) => port.said.push(m), disconnect: () => (port.open = false) };
        seen.ports.push(port);
        return port;
      },
    },
  };
  serve(chrome, rules);
  return { ...seen, open, on: listeners, click: (id) => listeners.click(open[id]) };
}
const tab = (id, url, more = {}) => ({ [id]: { id, url, title: "T", ...more } });

test("nothing is connected before the person gives a tab, and a second click ends all", async () => {
  const c = fake({ open: tab(1, "https://a.example/x") });
  assert.equal(c.ports.length, 0);
  await c.click(1);
  assert.deepEqual(c.asked, ["https://a.example/*"]);
  const [port] = c.ports;
  assert.equal(port.name, HOST);
  assert.deepEqual(port.said[0], { type: "hello", v: 1 });
  assert.deepEqual(port.said[1], { type: "state", sites: ["https://a.example"], tabs: [{ id: 1, site: "https://a.example", title: "T" }], stopped: false });
  assert.equal(c.badge[1], "ON");
  await c.click(1);
  assert.equal(port.open, false);
  assert.equal(c.badge[1], "");
});

test("refused pages, private windows and a no in Chrome's question give nothing", async () => {
  const pages = { ...tab(1, "https://www.paypal.com/"), ...tab(2, "https://a.example/", { incognito: true }), ...tab(3, "chrome://settings/"), ...tab(4, undefined) };
  const c = fake({ open: pages });
  for (const id of [1, 2, 3, 4]) await c.click(id);
  assert.deepEqual([c.asked, c.ports], [[], []]);
  const no = fake({ yes: false, open: tab(1, "https://a.example/") });
  await no.click(1);
  assert.equal(no.ports.length, 0);
});

test("a tab that goes elsewhere, is closed, or whose site is taken back is not given any more", async () => {
  for (const leave of [
    (c) => c.on.updated(1, { status: "loading" }, { id: 1 }),
    (c) => c.on.updated(1, {}, { id: 1, url: "https://b.example/" }),
    (c) => c.on.removed(1),
    (c) => c.on.taken({ origins: ["https://a.example/*"] }),
  ]) {
    const c = fake({ open: { ...tab(1, "https://a.example/"), ...tab(2, "http://localhost:3000/") } });
    await c.click(1);
    await c.click(2);
    c.on.updated(1, {}, { id: 1, url: "https://a.example/other" });
    assert.equal(c.ports[0].said.at(-1).tabs.length, 2);
    leave(c);
    assert.deepEqual(c.ports[0].said.at(-1).sites, ["http://localhost:3000"]);
    c.on.removed(2);
    assert.equal(c.ports[0].open, false, "the last one ends the connection");
  }
});

test("a call is answered for the tab as it is now, and anything else from the program ends the connection", async () => {
  const c = fake({ open: tab(1, "https://a.example/") });
  await c.click(1);
  const [port] = c.ports;
  const ask = async (call) => (await port.hear({ type: "call", id: 5, call }), port.said.at(-1));
  port.hear({ type: "welcome", v: 1 });
  assert.deepEqual((await ask({ tool: "tabs" })).result, [{ id: 1, site: "https://a.example", title: "T" }]);
  assert.equal((await ask({ tool: "read", tab: 2, site: "https://a.example" })).why, "no_tab");
  assert.equal((await ask({ tool: "read", tab: 1, site: "https://b.example" })).why, "moved");
  assert.equal((await ask({ tool: "read", tab: 1, site: "https://a.example" })).why, "not_yet");
  c.open[1].url = "https://b.example/";
  assert.equal((await ask({ tool: "read", tab: 1, site: "https://a.example" })).why, "moved");
  assert.equal(port.open, true);
  await port.hear({ type: "run", code: "1" });
  assert.equal(port.open, false);
});

test("when the program ends or is not there, nothing is given any more", async () => {
  const c = fake({ open: tab(1, "https://a.example/") });
  await c.click(1);
  c.ports[0].end();
  assert.equal(c.badge[1], "");
  await c.click(1);
  assert.equal(c.ports.length, 2, "a new click starts again");
  c.ports[0].end();
  assert.equal(c.ports[1].open, true, "the end of the old connection does not end the new one");
});

test("the site pattern has no port, as Chrome's permission has none", () => assert.equal(patternOf("http://localhost:3000"), "http://localhost/*"));
