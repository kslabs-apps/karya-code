// Without a browser: as much of a page as the scripts use, made of plain objects. That a real page gives the same
// is for the test in a real browser.
import assert from "node:assert/strict";
import { test } from "node:test";
import { BAR, bar, look } from "../page.js";
import { forPerson, textOf } from "../reading.js";
import rules from "../rules.js";

const text = (data) => ({ nodeType: 3, data });
function el(tag, attributes = {}, ...children) {
  const { hidden, faint, display = "block", shadow = null, size = 50, ...given } = attributes;
  const childNodes = children.map((c) => (typeof c === "string" ? text(c) : c));
  return {
    nodeType: 1, tagName: tag, childNodes, shadowRoot: shadow && { childNodes: shadow }, value: "", checked: false, type: "text", id: "", ...given, display,
    getAttribute: (n) => given[n] ?? null, checkVisibility: ({ opacityProperty }) => !hidden && !(faint && opacityProperty) && display !== "contents", getBoundingClientRect: () => ({ width: size, height: size }), assignedNodes: () => given.assigned ?? [],
    get textContent() { return childNodes.map((c) => c.data ?? c.textContent).join(""); },
  };
}

/** Runs a function as Chrome does: from its text, with nothing of its module around it. */
function inPage(func, globals, ...args) {
  const names = Object.keys(globals);
  return new Function(...names, `return (${func})(...arguments[${names.length}])`)(...Object.values(globals), args);
}
const seen = (body, { url = "https://a.example/", answers = [], most = 60_000, chrome } = {}) =>
  inPage(look, { document: { body, querySelectorAll: () => answers }, location: { href: url }, getComputedStyle: (e) => ({ display: e.display }), chrome, globalThis: { chrome } }, most, BAR);
const read = (body, tree = false, more) => textOf(rules, seen(body, more), tree).text;
const reason = (body, more) => forPerson(rules, seen(body, more));

test("what is visible is read, in its order, and nothing else", () => {
  const body = el("BODY", {},
    el("H1", {}, "  Title\n here "), el("P", {}, "One ", el("B", {}, "two"), " three"), el("DIV", { hidden: true }, "not this"), el("DIV", { faint: true }, "nor this", el("BUTTON", {}, "nor that")), el("DIV", { display: "contents" }, el("P", {}, "but this")),
    el("SCRIPT", {}, "let x"), el("div", { id: BAR }, "our own bar"), el("PRE", {}, "a\n  b"), el("X-PART", { shadow: [text("inside")] }, "outside"), el("IMG", { alt: "A cat" }), el("TR", {}, el("TD", {}, "1"), el("TD", {}, "2")));
  assert.equal(read(body), "Title here\n\nOne two three\n\nbut this\n\na\n  b\n\ninside\n[image: A cat]\n1 2");
  const links = el("BODY", {}, el("A", { href: "/x" }, "Docs"), " ", el("BUTTON", { "aria-label": "Close" }, "×"), " ", el("A", {}, "no link"), el("H2", {}, "Part"));
  assert.equal(read(links, true), "[link: Docs] [button: Close] no link\n[heading: Part]");
  assert.equal(read(links), "Docs Close no link\nPart");
});

test("what a field contains never leaves the page", () => {
  const typed = "4711-typed";
  const body = el("BODY", {},
    el("INPUT", { "aria-label": "Email", value: typed }), el("TEXTAREA", { placeholder: "Comment", value: typed }, typed), el("DIV", { contenteditable: "true", "aria-label": "Mail" }, typed), el("SELECT", { name: "land", value: typed }, el("OPTION", {}, typed)),
    el("INPUT", { name: "pan", value: typed }), el("INPUT", { type: "checkbox", labels: [{ textContent: " I  agree " }] }), el("INPUT", { type: "submit", value: "Send" }));
  const found = seen(body);
  assert.ok(!JSON.stringify(found).includes(typed));
  assert.equal(textOf(rules, found, true).text, "[field: Email, filled] [field: Comment, filled] [field: Mail, filled] [field: land, filled] [field: pan, for the person] [field: I agree, empty] [button: Send]");
});

test("pages for the person are found by their fields, frames and addresses", () => {
  const field = (attributes) => el("BODY", {}, el("INPUT", attributes));
  const frame = (src, more = {}) => el("BODY", {}, el("IFRAME", { src, ...more }));
  for (const [body, why] of [
    [field({ type: "password" }), "person_sign_in"], [field({ autocomplete: "current-password" }), "person_sign_in"],
    [field({ autocomplete: "one-time-code" }), "person_code"], [field({ placeholder: "Enter OTP" }), "person_code"], [field({ "aria-label": "ओटीपी डालें" }), "person_code"],
    [field({ autocomplete: "cc-number" }), "person_payment"], [field({ name: "cardNumber" }), "person_payment"], [frame("https://js.stripe.com/v3/elements"), "person_payment"],
    [frame("https://www.google.com/recaptcha/api2/anchor?size=normal"), "person_captcha"], [frame("https://newassets.hcaptcha.com/x"), "person_captcha"], [frame("https://challenges.cloudflare.com/x"), "person_captcha"],
    [el("BODY", {}, el("X-FORM", { shadow: [el("INPUT", { type: "password" })] })), "person_sign_in"],
    [el("BODY", {}, "4 7 1 1", el("INPUT", { autocomplete: "one-time-code", faint: true })), "person_code"],
    [field({ type: "password", hidden: true }), null], [frame("https://js.stripe.com/v3/controller", { size: 1 }), null], [frame("https://www.google.com/recaptcha/api2/anchor?size=invisible"), null],
    [frame("https://evil.example/hcaptcha.com/"), null], [field({ "aria-label": "Search" }), null], [field({ name: "pincode" }), null],
  ]) assert.equal(reason(body), why, JSON.stringify(body));
  const captcha = frame("https://www.google.com/recaptcha/api2/anchor?size=normal");
  assert.equal(reason(captcha, { answers: [{ value: "" }, { value: "x" }] }), null, "solved");
  for (const [url, why] of [["https://a.example/login", "person_sign_in"], ["https://a.example/en/checkout?x=1", "person_payment"], ["https://a.example/docs/x/login", null]]) assert.equal(reason(el("BODY"), { url }), why, url);
});

test("a closed part of the page is looked into, as Chrome lets extensions do", () => {
  const closed = el("X-LOGIN");
  const chrome = { dom: { openOrClosedShadowRoot: (e) => (e === closed ? { childNodes: [el("INPUT", { type: "password" })] } : null) } };
  assert.equal(reason(el("BODY", {}, closed), { chrome }), "person_sign_in");
});

test("long pages are cut at a whole sign, and hidden signs are left out", () => {
  const found = textOf(rules, seen(el("BODY", {}, "क".repeat(9_000))), false);
  assert.ok(found.cut && /^क+$/.test(found.text) && Buffer.byteLength(found.text) <= 18_000);
  assert.ok(seen(el("BODY", {}, "x".repeat(50), el("P", {}, "y".repeat(60))), { most: 100 }).cut);
  let deep = el("B", {}, "x");
  for (let i = 0; i < 2_000; i++) deep = el("B", {}, deep);
  assert.ok(seen(el("BODY", {}, deep)).cut);
  assert.equal(read(el("BODY", {}, "a\u200bb\u{e0041}\u202ec क्\u200dष")), "abc क्\u200dष");
});

test("the bar takes only real clicks, replaces itself and goes", () => {
  const made = [];
  const there = {};
  const element = (tag) => {
    const e = { tag, style: { setProperty() {} }, setAttribute() {}, append: (...c) => (e.children = c), attachShadow: ({ mode }) => ((e.mode = mode), (e.root = element("root"))), addListener: null, addEventListener: (_, f) => (e.click = f), remove: () => delete there[e.id], showPopover: () => (e.shown = true) };
    made.push(e);
    return e;
  };
  const document = { createElement: element, getElementById: (id) => there[id] ?? null, querySelectorAll: () => [], documentElement: { append: (e) => (there[e.id] = e) } };
  const sent = [];
  const chrome = { runtime: { sendMessage: async (m) => sent.push(m) } };
  inPage(bar, { document, chrome }, BAR, { text: "one", stop: "Stop" });
  inPage(bar, { document, chrome }, BAR, { text: "two", stop: "Stop" });
  const host = there[BAR];
  const [said, stop] = host.root.children;
  assert.deepEqual([host.mode, host.shown, said.textContent, stop.textContent], ["closed", true, "two", "Stop"]);
  stop.click({ isTrusted: false });
  assert.deepEqual(sent, []);
  stop.click({ isTrusted: true });
  assert.deepEqual(sent, [{ type: "stop" }]);
  inPage(bar, { document, chrome }, BAR, null);
  assert.deepEqual(there, {});
});
