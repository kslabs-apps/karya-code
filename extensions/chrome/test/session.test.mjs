import assert from "node:assert/strict";
import { test } from "node:test";
import { setImmediate as soon } from "node:timers/promises";
import { BAR, bar, look } from "../page.js";
import rules from "../rules.js";
import { AWAY, HOST, IN_TIME, serve } from "../session.js";

/** As much of Chrome as the worker uses. `pages`: what `look` finds in a tab. */
function fake({ yes = true, open = {}, pages = {}, clock } = {}) {
  const listeners = {};
  const on = (name) => ({ addListener: (f) => (listeners[name] = f) });
  const seen = { asked: [], ports: [], badge: {}, bar: {}, groups: {}, named: [], timers: [], looked: 0, acted: [], until: [], went: [] };
  let last = 100;
  const chrome = {
    action: { onClicked: on("click"), setBadgeText: async ({ tabId, text }) => void (seen.badge[tabId] = text), setTitle: async () => {} },
    i18n: { getMessage: (k) => k },
    tabs: {
      onRemoved: on("removed"),
      onUpdated: on("updated"),
      get: async (id) => (open[id] ? { groupId: -1, windowId: 1, ...open[id] } : Promise.reject(new Error("no tab"))),
      update: async (id, { url }) => void seen.went.push(url),
      group: async ({ tabIds: [id], groupId = ++last }) => ((seen.groups[id] = open[id].groupId = groupId), groupId),
      ungroup: async ([id]) => void (seen.groups[id] = open[id].groupId = -1),
    },
    tabGroups: { update: async (id, { title }) => void seen.named.push([id, title]) },
    scripting: {
      async executeScript({ target, func, args }) {
        if (func === bar) return (seen.bar[target.tabId] = args[1]?.text ?? null), [{}];
        assert.equal(func, look);
        if (args[0].go) return assert.deepEqual(target.frameIds, [0]), seen.acted.push([args[0].target, args[0].go.text]), seen.until.push(args[0].go.until), [{ result: "done" }];
        const all = () => Promise.resolve(pages[target.tabId]()).then((p) => [p].flat());
        // The page and its frames are looked at together.
        if (target.allFrames) return [{ frameId: 0, result: null }, ...(await (seen.both = all())).slice(1).map((result, i) => ({ frameId: i + 7, result }))];
        assert.deepEqual(target.frameIds, [0]);
        seen.job = args[0];
        seen.looked++;
        return [{ frameId: 0, result: (await (seen.both ?? all()))[0] }];
      },
    },
    permissions: { onRemoved: on("taken"), request: async ({ origins }) => (seen.asked.push(...origins), yes) },
    runtime: {
      id: "ours",
      onMessage: on("message"),
      connectNative(name) {
        const port = { name, said: [], open: true, onMessage: { addListener: (f) => (port.hear = f) }, onDisconnect: { addListener: (f) => (port.end = f) }, postMessage: (m) => port.said.push(m), disconnect: () => (port.open = false) };
        seen.ports.push(port);
        return port;
      },
    },
  };
  serve(chrome, rules, clock ?? ((f, time) => (time < 1000 ? f() : seen.timers.push([f, time]))));
  const click = async (id) => (await listeners.click(open[id]), await soon());
  return { ...seen, count: () => seen.looked, job: () => seen.job, open, on: listeners, click };
}
const tab = (id, url, more = {}) => ({ [id]: { id, url, title: "T", ...more } });
const page = (url, more = {}) => ({ url, parts: [{ as: "text", text: "Hello" }], frames: [], solved: false, cut: false, ...more });
const A = "https://a.example";

test("nothing is connected or shown before the person gives a tab, and a second click ends all", async () => {
  const c = fake({ open: tab(1, `${A}/x`) });
  assert.equal(c.ports.length, 0);
  await c.click(1);
  assert.deepEqual(c.asked, [`${A}/*`]);
  const [port] = c.ports;
  assert.equal(port.name, HOST);
  assert.deepEqual(port.said[0], { type: "hello", v: 1 });
  assert.deepEqual(port.said[1], { type: "state", sites: [A], tabs: [{ id: 1, site: A, title: "T" }], stopped: false });
  assert.deepEqual([c.badge[1], c.bar[1], c.named], ["ON", "bar", [[101, "Karya"]]]);
  await c.click(1);
  assert.deepEqual([port.open, c.badge[1], c.bar[1], c.groups[1]], [false, "", null, -1]);
});

test("refused pages, private windows and a no in Chrome's question give nothing", async () => {
  const pages = { ...tab(1, "https://www.paypal.com/"), ...tab(2, `${A}/`, { incognito: true }), ...tab(3, "chrome://settings/"), ...tab(4, undefined) };
  const c = fake({ open: pages });
  for (const id of [1, 2, 3, 4]) await c.click(id);
  assert.deepEqual([c.asked, c.ports, c.bar], [[], [], {}]);
  const no = fake({ yes: false, open: tab(1, `${A}/`) });
  await no.click(1);
  assert.equal(no.ports.length, 0);
});

test("one group for each window, and a group of the person's own is left alone", async () => {
  const c = fake({ open: { ...tab(1, `${A}/`), ...tab(2, `${A}/`), ...tab(3, `${A}/`, { windowId: 2 }), ...tab(4, `${A}/`, { groupId: 7 }) } });
  for (const id of [1, 2, 3, 4]) await c.click(id);
  assert.deepEqual([c.groups, c.named], [{ 1: 101, 2: 101, 3: 102 }, [[101, "Karya"], [102, "Karya"]]]);
  await c.click(4);
  assert.deepEqual([c.groups, c.open[4].groupId], [{ 1: -1, 2: -1, 3: -1 }, 7]);
});

test("a tab at another site is not there for the model, and is again when it comes back in time", async () => {
  for (const url of [undefined, "https://accounts.google.com/", "https://b.example/"]) {
    const c = fake({ open: tab(1, `${A}/`) });
    await c.click(1);
    const [port] = c.ports;
    c.on.updated(1, { status: "loading" }, { id: 1, url });
    assert.deepEqual([port.said.at(-1).tabs, port.said.at(-1).sites, c.badge[1], port.open], [[], [], "…", true]);
    await port.hear({ type: "call", id: 1, call: { tool: "read", tab: 1, site: A } });
    assert.deepEqual([port.said.at(-1).why, c.count()], ["no_tab", 0]);
    c.bar[1] = "gone with the page";
    c.on.updated(1, { status: "complete" }, { id: 1, url: `${A}/in`, title: "In" });
    await soon();
    assert.deepEqual([port.said.at(-1).tabs, c.badge[1], c.bar[1]], [[{ id: 1, site: A, title: "In" }], "ON", "bar"]);
    // The time of the first absence runs out in the middle of the second: that one has its own.
    c.on.updated(1, {}, { id: 1, url });
    const [[first, time], [second]] = c.timers;
    first();
    assert.deepEqual([time, port.open], [AWAY, true]);
    second();
    assert.deepEqual([port.open, c.badge[1]], [false, ""]);
  }
});

test("a tab that is closed or whose site is taken back is not given any more", async () => {
  for (const leave of [(c) => c.on.removed(1), (c) => c.on.taken({ origins: [`${A}/*`] })]) {
    const c = fake({ open: { ...tab(1, `${A}/`), ...tab(2, "http://localhost:3000/") } });
    await c.click(1);
    await c.click(2);
    assert.equal(c.ports[0].said.at(-1).tabs.length, 2);
    leave(c);
    assert.deepEqual(c.ports[0].said.at(-1).sites, ["http://localhost:3000"]);
    c.on.removed(2);
    assert.equal(c.ports[0].open, false, "the last one ends the connection");
  }
});

test("only the bar of a given tab, in the page itself, can press Stop", async () => {
  const c = fake({ open: { ...tab(1, `${A}/`), ...tab(2, `${A}/`) } });
  await c.click(1);
  const good = { id: "ours", frameId: 0, tab: { id: 1 } };
  for (const sender of [{ ...good, id: "other" }, { ...good, frameId: 3 }, { ...good, tab: { id: 2 } }, { id: "ours" }]) c.on.message({ type: "stop" }, sender);
  c.on.message({ type: "read" }, good);
  assert.equal(c.ports[0].open, true);
  c.on.message({ type: "stop" }, good);
  assert.equal(c.ports[0].open, false);
});

test("a page is read as it is now, or handed to the person, and the bar says which", async () => {
  let now = page(`${A}/`);
  const c = fake({ open: tab(1, `${A}/`), pages: { 1: () => now } });
  await c.click(1);
  const [port] = c.ports;
  const ask = async (call) => (await port.hear({ type: "call", id: 5, call }), port.said.at(-1));
  port.hear({ type: "welcome", v: 1 });
  port.hear({ type: "cancel", id: 4 });
  const read = { tool: "read", tab: 1, site: A };
  assert.deepEqual((await ask(read)).result, { text: "Hello", cut: false });
  assert.equal((await ask({ ...read, tab: 2 })).why, "no_tab");
  assert.equal((await ask({ ...read, site: "https://b.example" })).why, "moved");
  assert.equal((await ask({ ...read, tool: "cookies" })).why, "failed");
  now = page(`${A}/`, { parts: [{ as: "text", text: "secret" }, { as: "field", type: "password", autocomplete: "", names: [], filled: true }] });
  const refused = await ask(read);
  assert.deepEqual([refused, c.bar[1]], [{ type: "refused", id: 5, why: "person_sign_in" }, "person_sign_in"]);
  now = page(`${A}/in`);
  assert.equal((await ask(read)).result.text, "Hello");
  assert.equal(c.bar[1], "bar");
  now = page("https://b.example/");
  assert.equal((await ask(read)).why, "moved", "gone between the look at the tab and the look at the page");
  c.open[1].url = "https://b.example/";
  assert.equal((await ask(read)).why, "moved");
  await port.hear({ type: "run", code: "1" });
  assert.equal(port.open, false);
});

test("an act looks at the page again first, and hands it over as a read does", async () => {
  const button = { as: "open", kind: "button", name: "Send", to: [], near: [], also: [], file: false, disabled: false, wanted: true };
  let now = page(`${A}/`, { parts: [button] });
  const c = fake({ open: tab(1, `${A}/`, { status: "complete" }), pages: { 1: () => now } });
  await c.click(1);
  const [port] = c.ports;
  const ask = async (call) => (await port.hear({ type: "call", id: 5, call: { tab: 1, site: A, ...call } }), port.said.at(-1));
  await ask({ tool: "read", tree: true });
  const { first } = c.job();
  await ask({ tool: "read", tree: true });
  assert.ok(c.job().first > first + 1_000, "no number is given twice");
  const send = { tool: "click", target: 7, label: "Send" };
  assert.deepEqual((await ask(send)).result, { away: false });
  assert.deepEqual([c.job().target, c.job().first, c.acted], [7, null, [[7, null]]]);
  assert.equal((await ask({ ...send, label: "Cancel" })).why, "changed");
  now = page(`${A}/`, { parts: [button, { as: "field", type: "password", autocomplete: "", names: [], filled: false }] });
  assert.equal((await ask(send)).why, "person_sign_in");
  assert.equal(c.bar[1], "person_sign_in");
  assert.equal((await ask({ tool: "open", url: `${A}/x` })).why, "person_sign_in", "a page that the person is busy with is not taken away");
  now = page(`${A}/`, { parts: [button] });
  for (const [url, why] of [["https://b.example/", "other_site"], [`${A}/login`, "for_the_person"], ["javascript:1", "other_site"]]) assert.equal((await ask({ tool: "open", url })).why, why);
  assert.deepEqual([c.acted.length, c.went], [1, []]);
  assert.deepEqual((await ask({ tool: "open", url: `${A}/x` })).result, { away: false });
  assert.deepEqual(c.went, [`${A}/x`]);
});

test("what the caller does not wait for any more is not done, and the page is told until when", async () => {
  const button = { as: "open", kind: "button", name: "Send", to: [], near: [], also: [], file: false, disabled: false, wanted: true };
  for (const call of [{ tool: "click", target: 7, label: "Send" }, { tool: "open", url: `${A}/x` }]) {
    let done;
    const c = fake({ open: tab(1, `${A}/`, { status: "complete" }), pages: { 1: () => new Promise((r) => (done = r)) } });
    await c.click(1);
    const [port] = c.ports;
    for (const left of [true, false]) {
      const asked = port.hear({ type: "call", id: left ? 5 : 6, call: { tab: 1, site: A, ...call } });
      await soon();
      if (left) port.hear({ type: "cancel", id: 5 });
      done(page(`${A}/`, { parts: [button] }));
      await asked;
      assert.equal(c.acted.length + c.went.length, left ? 0 : 1, call.tool);
    }
    assert.ok(call.tool === "open" || (c.until[0] > Date.now() && c.until[0] <= Date.now() + IN_TIME));
    port.hear({ type: "cancel", id: 99 });
    assert.ok(port.open, "a cancel for what is over ends nothing");
  }
});

test("a frame that the extension may see hands the page over as the page itself does", async () => {
  const c = fake({ open: tab(1, `${A}/`), pages: { 1: () => [page(`${A}/`), page("about:srcdoc"), null, page(`${A}/x`, { parts: [{ as: "field", type: "password", autocomplete: "", names: [], filled: false }] })] } });
  await c.click(1);
  const [port] = c.ports;
  await port.hear({ type: "call", id: 5, call: { tool: "read", tab: 1, site: A } });
  assert.deepEqual([port.said.at(-1).why, c.bar[1]], ["person_sign_in", "person_sign_in"]);
});

test("Stop while a page is read gives nothing away", async () => {
  let done;
  const c = fake({ open: tab(1, `${A}/`), pages: { 1: () => new Promise((r) => (done = r)) } });
  await c.click(1);
  const [port] = c.ports;
  const asked = port.hear({ type: "call", id: 5, call: { tool: "read", tab: 1, site: A } });
  await soon();
  await c.click(1);
  const said = port.said.length;
  done(page(`${A}/`));
  await asked;
  assert.deepEqual([port.said.length, c.bar[1]], [said, null]);
});

test("when the program ends, is not there or is taken, nothing is given any more", async () => {
  const c = fake({ open: tab(1, `${A}/`) });
  await c.click(1);
  c.ports[0].end();
  assert.equal(c.badge[1], "");
  await c.click(1);
  assert.equal(c.ports.length, 2, "a new click starts again");
  c.ports[0].end();
  assert.equal(c.ports[1].open, true, "the end of the old connection does not end the new one");
  c.ports[1].hear({ type: "busy" });
  assert.deepEqual([c.ports[1].open, c.badge[1]], [false, ""]);
});

test("with a clock: back within 15 minutes the tab is given again, after them it is not", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const c = fake({ open: tab(1, `${A}/`), clock: setTimeout });
  const go = (url) => c.on.updated(1, { status: "loading" }, { id: 1, url });
  const [minute, state] = [60_000, () => [c.badge[1], c.ports[0].open, c.ports[0].said.at(-1).tabs.length]];
  c.on.click(c.open[1]);
  return soon().then(soon).then(() => {
    assert.deepEqual(state(), ["ON", true, 1]);
    go("https://b.example/");
    t.mock.timers.tick(15 * minute - 1);
    assert.deepEqual(state(), ["…", true, 0]);
    go(`${A}/in`);
    assert.deepEqual(state(), ["ON", true, 1]);
    t.mock.timers.tick(1); // the first absence would end now
    assert.deepEqual(state(), ["ON", true, 1]);
    // Another page elsewhere does not start the time again.
    go("https://b.example/");
    t.mock.timers.tick(10 * minute);
    go("https://c.example/");
    t.mock.timers.tick(5 * minute - 1);
    assert.deepEqual(state(), ["…", true, 0]);
    t.mock.timers.tick(1);
    assert.deepEqual([c.badge[1], c.ports[0].open], ["", false]);
    go(`${A}/`);
    assert.deepEqual([c.badge[1], c.ports.length, c.count()], ["", 1, 0], "too late: only a click gives it again");
  });
});
