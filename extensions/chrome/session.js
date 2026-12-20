// What the person has given and the connection to Karya Code's program. Both are only in this worker's memory:
// Chrome keeps the worker while the connection is open, and when either ends, nothing is given any more.

import { patternOf, refuseSite, siteOf } from "./policy.js";

export const HOST = "com.ks.code.browser";
export const VERSION = 1;
const LONGEST_TITLE = 70; // in signs, of up to four bytes: the program takes 300 bytes

/** Must be called at once when the worker starts: Chrome wakes it only for listeners that are there by then. */
export function serve(chrome, rules) {
  const tabs = new Map(); // id -> { site, title }
  let port = null;

  const show = (tabId, text, title) => {
    // A tab may be gone by now.
    const quiet = (done) => done?.catch?.(() => {});
    quiet(chrome.action.setBadgeText({ tabId, text }));
    quiet(chrome.action.setTitle({ tabId, title: chrome.i18n.getMessage(title) }));
  };

  const tell = () => {
    const listed = [...tabs].map(([id, t]) => ({ id, ...t }));
    port?.postMessage({ type: "state", sites: [...new Set(listed.map((t) => t.site))], tabs: listed, stopped: false });
  };

  /** Ends everything, whoever wanted it. The program learns it by the end of its input. */
  function stop(title = "action") {
    const [old, given] = [port, [...tabs.keys()]];
    port = null;
    tabs.clear();
    old?.disconnect();
    for (const id of given) show(id, "", title);
  }

  function drop(id) {
    if (!tabs.delete(id)) return;
    show(id, "", "action");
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
    if (message?.type !== "call" || !Number.isSafeInteger(message.id)) return stop("not_connected");
    const answered = port;
    const answer = await run(message.call).catch(() => ({ why: "failed" }));
    if (port !== answered) return;
    port.postMessage(answer.why ? { type: "refused", id: message.id, why: answer.why } : { type: "done", id: message.id, result: answer.result });
  }

  async function run(call) {
    if (call?.tool === "tabs") return { result: [...tabs].map(([id, t]) => ({ id, ...t })) };
    const given = tabs.get(call?.tab);
    if (!given) return { why: "no_tab" };
    // The tab as it is now, not as it was when the person was asked.
    if (given.site !== call.site || siteOf((await chrome.tabs.get(call.tab)).url) !== call.site) return { why: "moved" };
    return { why: "not_yet" }; // reading and acting come with the script for the page
  }

  // The icon is the only way in. The click is what Chrome needs to ask for the site, so nothing waits before that.
  chrome.action.onClicked.addListener(async (tab) => {
    if (tabs.has(tab.id)) return stop();
    const site = siteOf(tab.url);
    if (!site || tab.incognito || refuseSite(rules, site)) return show(tab.id, "–", "refused");
    if (!(await chrome.permissions.request({ origins: [patternOf(site)] }))) return;
    // It may have gone elsewhere while the person was asked.
    const now = await chrome.tabs.get(tab.id).catch(() => null);
    if (siteOf(now?.url) !== site) return;
    tabs.set(tab.id, { site, title: [...(now.title ?? "")].slice(0, LONGEST_TITLE).join("") });
    show(tab.id, "ON", "stop");
    connect();
    tell();
  });

  chrome.tabs.onRemoved.addListener(drop);
  chrome.tabs.onUpdated.addListener((id, _change, tab) => {
    const given = tabs.get(id);
    // Chrome tells no address of a site that was not given: that counts as gone.
    if (given && siteOf(tab.url) !== given.site) drop(id);
    else if (given) show(id, "ON", "stop"); // Chrome forgets a tab's badge with each new page
  });
  chrome.permissions.onRemoved.addListener(({ origins = [] }) => {
    for (const [id, { site }] of tabs) if (origins.includes(patternOf(site))) drop(id);
  });
}
