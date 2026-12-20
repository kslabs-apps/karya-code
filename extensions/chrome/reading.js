// What becomes of a page that was looked at (`page.js`): for the person, or a text for the model. Pure.

import { hasCard, refuseClick, refuseField, refusePage, says, siteOf } from "./policy.js";

/** Somewhat less than the app hands on. */
const LONGEST = 18_000;

// The names of fields that make the whole page the person's. Fields that are only refused themselves are in
// `rules.js`; this list is here because only the extension sees fields.
const CARD = [["cvv", "cvv2", "cvc", "csc", "सीवीवी"], ["cardnumber", "cardno", "creditcard", "debitcard", "securitycode", "कार्डनंबर", "कार्डनम्बर"]];
const CODE = [["otp", "totp", "ओटीपी"], ["onetimecode", "onetimepassword", "verificationcode", "authenticationcode", "ओटीपी"]];
const PAY_PATHS = ["checkout", "payment", "payments", "pay"];
const CAPTCHA = /^https:\/\/(www\.google\.com\/recaptcha|www\.recaptcha\.net\/recaptcha|([a-z0-9-]+\.)*hcaptcha\.com|challenges\.cloudflare\.com|([a-z0-9-]+\.)*(arkoselabs|funcaptcha|captcha-delivery)\.com)\//;
const PAYING = /^https:\/\/([a-z0-9-]+\.)*(stripe\.com|paypal\.com|razorpay\.com|adyen\.com|braintreegateway\.com|checkout\.com|payu\.in|juspay\.in|cashfree\.com)\//;

/** Why a page is the person's to deal with, as the program's word, or null. */
export function forPerson(rules, { url, parts, frames, solved }) {
  const fields = parts.filter((p) => p.as === "field");
  const auto = (f) => f.autocomplete.toLowerCase().split(/\s+/);
  const called = (f, [words, pieces]) => f.names.some((n) => says(n, words, pieces));
  if (frames.some((f) => PAYING.test(f)) || fields.some((f) => auto(f).some((a) => a.startsWith("cc-")) || called(f, CARD))) return "person_payment";
  if (fields.some((f) => auto(f).includes("one-time-code") || called(f, CODE))) return "person_code";
  if (fields.some((f) => f.type === "password" || auto(f).some((a) => a === "current-password" || a === "new-password"))) return "person_sign_in";
  // One that was solved stays on the page, and the invisible kind is on pages that ask nothing.
  if (!solved && frames.some((f) => CAPTCHA.test(f) && !f.includes("size=invisible"))) return "person_captcha";
  if (!refusePage(rules, url)) return null;
  return url.split("/").slice(3, 5).some((folder) => PAY_PATHS.includes(folder.split(/[?#]/)[0].toLowerCase())) ? "person_payment" : "person_sign_in";
}

/**
 * The text for the model. With `tree`, headings and images are marked, and links, buttons and fields stand there
 * with their number and name, as `click` and `fill` take them.
 */
export function textOf(rules, { parts, cut }, tree) {
  let out = "";
  const open = [];
  let named = 0; // inside of something whose name stands there already
  const put = (text) => (out += `${/\S$/.test(out) ? " " : ""}${text} `);
  const mark = (p, kind, name) => `${kind}${p.number ? ` ${p.number}` : ""} ${JSON.stringify(name)}`;
  for (const p of parts) {
    if (p.as === "open") {
      const whole = tree && p.name !== undefined;
      open.push({ whole, close: tree || p.kind === "image" });
      if (named) void 0;
      else if (whole) put(`[${mark(p, p.kind, p.name)}${p.disabled ? ", disabled" : ""}]`);
      else if (tree || p.kind === "image") out += `[${p.kind}: `;
      named += whole ? 1 : 0;
    } else if (p.as === "close") {
      const { whole, close } = open.pop();
      named -= whole ? 1 : 0;
      if (!named && !whole && close) out += "]";
    } else if (named) continue;
    else if (p.as === "text") out += !p.plain && /(^|\s)$/.test(out.slice(-1)) ? p.text.trimStart() : p.text;
    else if (p.as === "line") out += "\n";
    else if (!p.faint) {
      const name = p.names[0] ?? p.type;
      const refused = refuseField(rules, p);
      put(`[${tree && !refused ? mark(p, "field", name) : `field: ${name}`}, ${refused ? "for the person" : p.filled ? "filled" : "empty"}${p.disabled ? ", disabled" : ""}]`);
    }
  }
  // Signs that nobody sees can carry words for a model. The joiners stay: Hindi needs them.
  out = out.replace(/[\u00AD\u200B\u2060-\u2064\u202A-\u202E\u2066-\u2069\uFEFF\u{E0000}-\u{E007F}]/gu, "");
  out = out.replace(/[ \t\u00A0]+\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim();
  const bytes = new TextEncoder().encode(out);
  if (bytes.length <= LONGEST) return { text: out, cut };
  return { text: new TextDecoder().decode(bytes.subarray(0, LONGEST)).replace(/\uFFFD+$/, ""), cut: true };
}

/** Why this part of the page is not clicked or filled, or null. `call`: the one that the person said yes to. */
export function refuseAct(rules, part, call, site) {
  if (!part) return "gone";
  const field = part.as === "field";
  if ((field ? (part.names[0] ?? part.type) : part.name) !== call.label) return "changed";
  if (field && refuseField(rules, part)) return "for_the_person";
  if (part.disabled) return "disabled";
  const tick = field && (part.type === "checkbox" || part.type === "radio");
  if (call.tool === "fill") return !field || tick ? "not_taken" : hasCard(call.text) ? "for_the_person" : null;
  if (field) return tick ? null : "disabled";
  if (refuseClick(rules, part.name)) return "person_payment";
  // A script of the page may still go anywhere, as with any button; then the tab is not given any more.
  if (part.to === null || (part.to.startsWith("javascript:") && !part.file)) return null;
  if (part.file || siteOf(part.to) !== site) return "other_site";
  return refusePage(rules, part.to) ? "person_sign_in" : null;
}
