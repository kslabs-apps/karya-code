// What becomes of a page that was looked at (`page.js`): for the person, or a text for the model. Pure.

import { refuseField, refusePage, says } from "./policy.js";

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

/** The text for the model. With `tree`, headings, links, buttons and images are marked. */
export function textOf(rules, { parts, cut }, tree) {
  let out = "";
  const open = [];
  for (const p of parts) {
    if (p.as === "text") out += !p.plain && /(^|\s)$/.test(out.slice(-1)) ? p.text.trimStart() : p.text;
    else if (p.as === "line") out += "\n";
    else if (p.as === "open") {
      open.push(p.kind);
      if (tree || p.kind === "image") out += `[${p.kind}: `;
    } else if (p.as === "close") {
      if (open.pop() === "image" || tree) out += "]";
    } else if (!p.faint) out += `${/\S$/.test(out) ? " " : ""}[field: ${p.names[0] ?? p.type}, ${refuseField(rules, p) ? "for the person" : p.filled ? "filled" : "empty"}] `;
  }
  // Signs that nobody sees can carry words for a model. The joiners stay: Hindi needs them.
  out = out.replace(/[\u00AD\u200B\u2060-\u2064\u202A-\u202E\u2066-\u2069\uFEFF\u{E0000}-\u{E007F}]/gu, "");
  out = out.replace(/[ \t\u00A0]+\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim();
  const bytes = new TextEncoder().encode(out);
  if (bytes.length <= LONGEST) return { text: out, cut };
  return { text: new TextDecoder().decode(bytes.subarray(0, LONGEST)).replace(/\uFFFD+$/, ""), cut: true };
}
