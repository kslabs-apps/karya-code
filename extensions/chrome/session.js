// What the person has given and the connection to Karya Code's program. Both are only in this worker's memory:
// Chrome keeps the worker while the connection is open, and when either ends, nothing is given any more.

import { BAR, bar, look } from "./page.js";
import { isFile, patternOf, refusePage, refuseSite, siteOf } from "./policy.js";
import { forPerson, refuseAct, textOf } from "./reading.js";

export const HOST = "com.ks.code.browser";
export const VERSION = 1;
const LONGEST_TITLE = 70; // in signs, of up to four bytes: the program takes 300 bytes
const MOST_SIGNS = 60_000;
const MOST_NUMBERS = 2_000; // of one page, as in `look`
/** A click or text that the page did not take by then is not made any more, however long the page was busy. */
export const IN_TIME = 2_000;
/** How long the frames of a page are waited for. Chrome says nothing of one before it has loaded. */
export const FRAMES_IN_TIME = 3_000;
/** How long a tab may be at another site, as when the person signs in there, and still be given when it is back. */
export const AWAY = 15 * 60_000;

/** Must be called at once when the worker starts: Chrome wakes it only for listeners that are there by then. */
export function serve(chrome, rules, later = setTimeout) {
  /** id -> { site, title, away }. `away` is null, or a mark of its own for each time that the tab left. */
  const tabs = new Map();
  let port = null;
  /** The last number that something on a page got: never the same twice, so an old one is never taken for a new one. */
  let numbers = 0;
  /** The calls that are under way, by their number; `off` when nobody waits for the answer any more. */
  const running = new Map();

  // A tab may be gone by now, or Chrome may not touch it while the person drags it.
  const quiet = (done) => Promise.resolve(done).catch(() => {});
  const word = (key) => chrome.i18n.getMessage(key);
  const titleOf = (tab) => [...(tab.title ?? "")].slice(0, LONGEST_TITLE).join("");
  const inPage = (tabId, func, args) => chrome.scripting.executeScript({ target: { tabId, frameIds: [0] }, func, args });

  /**
   * Also in the frames that the extension may see: the page's own, and those of sites that the person allowed before.
   * `frames` is null when one of these did not answer: nobody knows what it asks for.
   */
  async function lookAt(tabId, job) {
    const args = { most: MOST_SIGNS, first: null, target: null, go: null, inner: false };
    const inner = chrome.scripting.executeScript({ target: { tabId, allFrames: true }, func: look, args: [{ ...args, inner: true }] });
    quiet(inner); // it may end long after nobody waits for it
    const [{ result: page } = {}] = await inPage(tabId, look, [{ ...args, ...job }]);
    if (!page) throw new Error("no page");
    const late = new Promise((r) => later(() => r(null), FRAMES_IN_TIME));
    const frames = await Promise.race([inner, late]);
    return { page, frames: frames?.filter((f) => f.frameId !== 0 && f.result).map((f) => f.result) ?? null };
  }

  const show = (tabId, text, title) => {
    quiet(chrome.action.setBadgeText({ tabId, text }));
    quiet(chrome.action.setTitle({ tabId, title: word(title) }));
  };
  const showBar = (tabId, key = "bar") => quiet(inPage(tabId, bar, [BAR, { text: word(key), stop: word("bar_stop") }]));

  /** Into the group "Karya" of its window. A tab that the person has in a group of their own stays there. */
  async function group(id) {
    const { windowId, groupId } = await chrome.tabs.get(id);
    if (groupId !== -1) return;
    for (const other of tabs.keys()) {
      const there = other === id ? null : await chrome.tabs.get(other).catch(() => null);
      if (there?.windowId === windowId && tabs.get(other)?.grouped === there.groupId) {
        await chrome.tabs.group({ tabIds: [id], groupId: there.groupId });
        return note(id, there.groupId);
      }
    }
    const made = await chrome.tabs.group({ tabIds: [id], createProperties: { windowId } });
    note(id, made);
    await chrome.tabGroups.update(made, { title: "Karya", color: "orange" });
  }
  // Stop may have come while Chrome made the group.
  const note = (id, made) => (tabs.has(id) ? void (tabs.get(id).grouped = made) : quiet(chrome.tabs.ungroup([id])));

  function unmark(id, given, title) {
    show(id, "", title);
    if (!given.away) quiet(inPage(id, bar, [BAR, null]));
    if (given.grouped !== undefined) quiet(chrome.tabs.ungroup([id]));
  }

  const tell = () => {
    const listed = [...tabs].filter(([, t]) => !t.away).map(([id, { site, title }]) => ({ id, site, title }));
    port?.postMessage({ type: "state", sites: [...new Set(listed.map((t) => t.site))], tabs: listed, stopped: false });
  };

  /** Ends everything, whoever wanted it. The program learns it by the end of its input. */
  function stop(title = "action") {
    const [old, given] = [port, [...tabs]];
    port = null;
    tabs.clear();
    old?.disconnect();
    for (const [id, t] of given) unmark(id, t, title);
  }

  function drop(id) {
    const given = tabs.get(id);
    if (!tabs.delete(id)) return;
    unmark(id, given, "action");
    if (tabs.size === 0) stop();
    else tell();
  }

  function connect() {
    if (port) return;
    const mine = chrome.runtime.connectNative(HOST);
    port = mine;
    mine.onMessage.addListener((m) => mine === port && heard(m));
    mine.onDisconnect.addListener(() => {
      void chrome.runtime.lastError; // else Chrome writes it down as an error nobody looked at
      if (mine === port) stop("not_connected");
    });
    mine.postMessage({ type: "hello", v: VERSION });
  }

  async function heard(message) {
    if (message?.type === "welcome" && message.v === VERSION) return;
    if (message?.type === "cancel") {
      const left = running.get(message.id);
      if (left) left.off = true;
      return;
    }
    if (message?.type === "busy") return stop("busy");
    if (message?.type !== "call" || !Number.isSafeInteger(message.id)) return stop("not_connected");
    const [asked, wanted] = [port, { off: false }];
    running.set(message.id, wanted);
    const answer = await run(message.call, wanted).catch(() => ({ why: "failed" }));
    if (running.get(message.id) === wanted) running.delete(message.id);
    if (port !== asked || wanted.off) return;
    port.postMessage(answer.why ? { type: "refused", id: message.id, why: answer.why } : { type: "done", id: message.id, result: answer.result });
  }

  async function run(call, wanted) {
    const given = tabs.get(call?.tab);
    if (!given || given.away) return { why: "no_tab" };
    // The tab as it is now, not as it was when the person was asked.
    if (given.site !== call.site || siteOf((await chrome.tabs.get(call.tab)).url) !== call.site) return { why: "moved" };
    const acts = call.tool === "click" || call.tool === "fill";
    if (!acts && !["read", "open"].includes(call.tool)) return { why: "failed" };
    const first = call.tree === true ? numbers + 1 : null;
    if (first) numbers += MOST_NUMBERS;
    const { page, frames } = await lookAt(call.tab, { first, target: acts ? call.target : null });
    // The page may have changed on the way, and Stop may have been pressed, or the caller has left.
    const over = () => wanted.off || tabs.get(call.tab) !== given || given.away;
    if (over() || siteOf(page.url) !== call.site) return { why: "moved" };
    const why = [page, ...(frames ?? [])].map((p) => forPerson(rules, p)).find(Boolean) ?? (frames ? undefined : "not_loaded");
    showBar(call.tab, why?.startsWith("person_") ? why : "bar");
    if (why) return { why };
    if (call.tool === "open") {
      if (siteOf(call.url) !== call.site) return { why: "other_site" };
      if (refusePage(rules, call.url)) return { why: "for_the_person" };
      if (isFile(rules, call.url)) return { why: "other_site" };
      await chrome.tabs.update(call.tab, { url: call.url });
      return settled(call.tab);
    }
    if (!acts) return { result: textOf(rules, page, call.tree === true) };
    const part = page.parts.find((p) => p.wanted);
    const no = refuseAct(rules, part, call, call.site);
    if (no) return { why: no };
    const [{ result: end }] = await inPage(call.tab, look, [{ target: call.target, go: { text: call.tool === "fill" ? call.text : null, is: part.is, until: Date.now() + IN_TIME } }]);
    // Nothing is what Chrome says when it went wrong in the page.
    return end === "done" ? settled(call.tab) : { why: end ?? "failed" };
  }

  /** Waits for the page that an act may have led to. */
  async function settled(id) {
    for (let i = 0; i < 40; i++) {
      await new Promise((r) => later(r, 250));
      const tab = await chrome.tabs.get(id).catch(() => null);
      if (!tab || (tab.status === "complete" && !tab.pendingUrl)) break;
    }
    return { result: { away: tabs.get(id)?.away !== null } };
  }

  // The icon is the only way in. The click is what Chrome needs to ask for the site, so nothing waits before that.
  chrome.action.onClicked.addListener(async (tab) => {
    if (tabs.has(tab.id)) return stop();
    const site = siteOf(tab.url);
    if (!site || tab.incognito || refuseSite(rules, site)) return show(tab.id, "–", "refused");
    if (!(await chrome.permissions.request({ origins: [patternOf(site)] }))) return;
    // It may have gone elsewhere while the person was asked.
    const now = await chrome.tabs.get(tab.id).catch(() => null);
    if (siteOf(now?.url) !== site || tabs.has(tab.id)) return;
    tabs.set(tab.id, { site, title: titleOf(now), away: null });
    show(tab.id, "ON", "stop");
    connect();
    tell();
    showBar(tab.id);
    quiet(group(tab.id));
  });

  chrome.tabs.onRemoved.addListener(drop);
  chrome.tabs.onUpdated.addListener((id, change, tab) => {
    const given = tabs.get(id);
    if (!given) return;
    // Chrome tells no address of a site that was not given: that counts as another one.
    const back = siteOf(tab.url) === given.site;
    if (!back && !given.away) {
      const away = (given.away = {});
      later(() => tabs.get(id)?.away === away && drop(id), AWAY);
      tell();
    } else if (back && (given.away || (change.title !== undefined && titleOf(tab) !== given.title))) {
      given.away = null;
      given.title = titleOf(tab);
      tell();
    }
    // Chrome forgets a tab's badge, and the page its bar, with each new page.
    show(id, back ? "ON" : "…", back ? "stop" : "away");
    if (back && change.status === "complete") showBar(id);
  });
  chrome.permissions.onRemoved.addListener(({ origins = [] }) => {
    for (const [id, { site }] of tabs) if (origins.includes(patternOf(site))) drop(id);
  });

  // Only the bar speaks to the worker, and only from the page itself, not from a frame in it.
  chrome.runtime.onMessage.addListener((message, sender) => {
    if (sender.id === chrome.runtime.id && sender.frameId === 0 && tabs.has(sender.tab?.id) && message?.type === "stop") stop();
  });
}
