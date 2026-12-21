// Without a browser: as much of a page as the scripts use, made of plain objects. That a real page gives the same
// is for the test in a real browser.
import assert from "node:assert/strict";
import { test } from "node:test";
import { BAR, bar, look } from "../page.js";
import { forPerson, refuseAct, textOf } from "../reading.js";
import rules from "../rules.js";

const text = (data) => ({ nodeType: 3, data });
function el(tag, attributes = {}, ...children) {
  const { hidden, faint, display = "block", shadow = null, size = 50, ...given } = attributes;
  const childNodes = children.map((c) => (typeof c === "string" ? text(c) : c));
  return {
    nodeType: 1, tagName: tag, childNodes, shadowRoot: shadow && { childNodes: shadow }, value: "", labels: [], checked: false, type: "text", id: "", ...given, display,
    getAttribute: (n) => given[n] ?? null, checkVisibility: ({ opacityProperty }) => !hidden && !(faint && opacityProperty) && display !== "contents", getBoundingClientRect: () => ({ width: size, height: size }), assignedNodes: () => given.assigned ?? [], hasAttribute: (n) => n in given, querySelector: () => null,
    get innerText() { return hidden ? "" : this.textContent; },
    get textContent() { return childNodes.map((c) => c.data ?? c.textContent).join(""); },
  };
}

/** Runs a function as Chrome does: from its text, with nothing of its module around it. */
function inPage(func, globals, ...args) {
  const names = Object.keys(globals);
  return new Function(...names, `return (${func})(...arguments[${names.length}])`)(...Object.values(globals), args);
}
const seen = (body, { url = "https://a.example/", answers = [], most = 60_000, chrome, first = null, karyaBar } = {}) =>
  inPage(look, { document: { body, documentElement: el("HTML", {}, body), querySelectorAll: () => answers }, location: { href: url }, getComputedStyle: (e) => ({ display: e.display }), chrome, globalThis: { chrome, karyaBar } }, { most, first, target: null });
const read = (body, tree = false, more) => textOf(rules, seen(body, more), tree).text;
const reason = (body, more) => forPerson(rules, seen(body, more));

test("what is visible is read, in its order, and nothing else", () => {
  const ours = el("div", {}, "our own bar");
  const body = el("BODY", {},
    el("H1", {}, "  Title\n here "), el("P", {}, "One ", el("B", {}, "two"), " three"), el("DIV", { hidden: true }, "not this"), el("DIV", { faint: true }, "nor this", el("BUTTON", {}, "nor that")), el("DIV", { display: "contents" }, el("P", {}, "but this")),
    el("SCRIPT", {}, "let x"), ours, el("PRE", {}, "a\n  b"), el("X-PART", { shadow: [text("inside")] }, "outside"), el("IMG", { alt: "A cat" }), el("TR", {}, el("TD", {}, "1"), el("TD", {}, "2")));
  assert.equal(read(body, false, { karyaBar: ours }), "Title here\n\nOne two three\n\nbut this\n\na\n  b\n\ninside\n[image: A cat]\n1 2");
  const links = el("BODY", {}, el("A", { href: "/x" }, "Docs"), " ", el("BUTTON", { "aria-label": "Close" }, "×"), " ", el("A", {}, "no link"), el("H2", {}, "Part"));
  assert.equal(read(links, true), "[link \"Docs\"] [button \"× (Close)\"] no link\n[heading: Part]");
  assert.equal(read(links), "Docs × no link\nPart");
});

test("what a field contains never leaves the page", () => {
  const typed = "4711-typed";
  const body = el("BODY", {},
    el("INPUT", { "aria-label": "Email", value: typed }), el("TEXTAREA", { placeholder: "Comment", value: typed }, typed), el("DIV", { contenteditable: "true", "aria-label": "Mail" }, typed), el("SELECT", { name: "land", value: typed }, el("OPTION", {}, typed)),
    el("INPUT", { name: "pan", value: typed }), el("INPUT", { type: "checkbox", labels: [el("LABEL", {}, " I  agree ")] }), el("INPUT", { type: "submit", value: "Send" }));
  const found = seen(body);
  assert.ok(!JSON.stringify(found).includes(typed));
  assert.equal(textOf(rules, found, true).text, '[field "Email", filled] [field "Comment", filled] [field "Mail", filled] [field "land", filled] [field: pan, for the person] [field "I agree", empty] [button "Send"]');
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
    [field({ "aria-label": "Enter the 6-digit code" }), "person_code"], [el("BODY", {}, ...[1, 2, 3, 4].map((i) => el("INPUT", { "aria-label": `Digit ${i}` }))), "person_code"], [el("BODY", {}, ...[1, 2, 3, 4].map(() => el("INPUT", { maxlength: "1" }))), "person_code"],
    ...["2FA code", "Authenticator code", "Código de verificación", "Bestätigungscode", "Security code"].map((name) => [field({ "aria-label": name }), "person_code"]), [field({ name: "code", inputmode: "numeric", maxlength: "6" }), "person_code"],
    ...[{ "aria-label": "SMS code" }, { "aria-label": "Enter code", maxlength: "6" }, { "aria-label": "Code", inputmode: "numeric" }, { "aria-label": "Enter the 6-digit number we sent" }, { placeholder: "6 अंकों का कोड" }].map((f) => [field(f), "person_code"]),
    ...[{ "aria-label": "Code" }, { "aria-label": "Promo code", maxlength: "6" }, { "aria-label": "HSN code", inputmode: "numeric" }, { "aria-label": "10-digit mobile number" }, { "aria-label": "6-digit PIN code" }, { "aria-label": "Source code", maxlength: "5000" }].map((f) => [field(f), null]), [field({ inputmode: "numeric", maxlength: "6" }), "person_code"],
    ...["Kartennummer", "Numéro de carte"].map((name) => [field({ "aria-label": name }), "person_payment"]), [field({ "aria-label": "Enter the captcha" }), "person_captcha"], [el("BODY", {}, el("DIV", { contenteditable: "true" }, el("INPUT", { type: "password" }))), "person_sign_in"],
    ...["pincode", "Postal code", "Discount code", "Country code"].map((name) => [field({ name, inputmode: "numeric", maxlength: "6" }), null]), [field({ name: "year", inputmode: "numeric", maxlength: "4" }), null], [field({ name: "qty", type: "number", maxlength: "2" }), null],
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
  assert.equal(reason(el("BODY", {}, deep)), "too_large");
  assert.equal(reason(el("BODY", {}, "x".repeat(70_000), el("INPUT", { type: "password" }))), "person_sign_in");
  assert.equal(reason(el("BODY", {}, "x".repeat(70_000), el("IFRAME", { src: "https://js.stripe.com/v3/elements" }))), "person_payment");
  assert.equal(read(el("BODY", {}, "a\u200bb\u{e0041}\u202ec क्\u200dष")), "abc क्\u200dष");
});

test("only what the person said yes to is clicked or filled, and never what is theirs", () => {
  const A = "https://a.example";
  const button = { as: "open", kind: "button", name: "Send", to: [], near: [], also: [], file: false, disabled: false };
  const link = { ...button, kind: "link", name: "Docs", to: [`${A}/docs`] };
  const field = { as: "field", type: "text", autocomplete: "", names: ["Email", "mail"], filled: false, disabled: false };
  const no = (part, label, tool = "click", text = "x") => refuseAct(rules, part, { tool, label, text }, A);
  for (const [why, found] of [
    [null, no(button, "Send")], [null, no(link, "Docs")], [null, no({ ...link, to: ["javascript:void(0)"] }, "Docs")], [null, no({ ...field, type: "checkbox" }, "Email")], [null, no(field, "Email", "fill")],
    ["gone", no(undefined, "Send")], ["changed", no(button, "send")], ["changed", no(field, "mail", "fill")], ["disabled", no({ ...button, disabled: true }, "Send")], ["disabled", no(field, "Email")],
    ["person_payment", no({ ...button, name: "Pay now" }, "Pay now")], ["person_sign_in", no({ ...link, to: [`${A}/login`] }, "Docs")],
    ["other_site", no({ ...link, to: ["https://b.example/"] }, "Docs")], ["other_site", no({ ...link, to: ["mailto:a@b.example"] }, "Docs")], ["other_site", no({ ...link, file: true }, "Docs")], ["other_site", no({ ...link, to: [`${A}/a.zip?x`] }, "Docs")],
    ["other_site", no({ ...button, to: [`${A}/x`, "https://b.example/"] }, "Send")], ["other_site", no({ ...button, near: ["https://b.example/"] }, "Send")], ["person_payment", no({ ...button, also: ["Pay now"] }, "Send")],
    ["changed", no({ ...button, row: "Mail A" }, "Send")], [null, no({ ...button, row: "Mail A" }, "Send (in: Mail A)")], ["changed", no({ ...button, which: "1 of 2" }, "Send")], ["changed", no({ ...button, changed: true }, "Send")], ["other_site", no({ ...button, to: ["https://b.example/form"] }, "Send")],
    ["for_the_person", no({ ...field, names: ["Email", "upi"] }, "Email", "fill")], ["for_the_person", no(field, "Email", "fill", "4111 1111 1111 1111")], ["not_taken", no({ ...field, type: "radio" }, "Email", "fill")], ["not_taken", no(button, "Send", "fill")],
  ]) assert.equal(found, why);
});

test("numbers are given only with the marks, from the one that was asked for, and never to what is the person's", () => {
  const body = el("BODY", {}, el("A", { href: "/x", to: 1 }, "Docs"), el("INPUT", { name: "pan" }), el("BUTTON", { disabled: true }, "Send"));
  const found = seen(body, { first: 41 });
  assert.equal(textOf(rules, found, true).text, '[link 41 "Docs"] [field: pan, for the person] [button 43 "Send", disabled]');
  assert.ok(!/4[123]/.test(read(body, true)));
});

test("the bar takes only real clicks, replaces itself and goes", () => {
  const made = [];
  const there = {};
  const element = (tag) => {
    const e = { tag, style: { setProperty() {} }, setAttribute() {}, append: (...c) => (e.children = c), attachShadow: ({ mode }) => ((e.mode = mode), (e.root = element("root"))), addListener: null, addEventListener: (_, f) => (e.click = f), remove: () => delete there[e.id], showPopover: () => (e.shown = true) };
    made.push(e);
    return e;
  };
  const document = { createElement: element, getElementById: (id) => there[id] ?? null, querySelectorAll: () => [], querySelector: () => document.documentElement, documentElement: { append: (e) => (there[e.id] = e) } };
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
