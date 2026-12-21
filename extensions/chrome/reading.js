// What becomes of a page that was looked at (`page.js`): for the person, or a text for the model. Pure.

import { foldersOf, hasCard, isFile, refuseClick, refuseField, refusePage, says, siteOf } from "./policy.js";

/** Somewhat less than the app hands on. */
const LONGEST = 18_000;

// The names of fields that make the whole page the person's. Fields that are only refused themselves are in
// `rules.js`; this list is here because only the extension sees fields.
const CARD = [["cvv", "cvv2", "cvc", "csc", "सीवीवी"], ["cardnumber", "cardno", "creditcard", "debitcard", "कार्डनंबर", "कार्डनम्बर", "kartennummer", "kreditkarte", "numérodecarte", "numerodecarte", "númerodetarjeta", "numerodetarjeta"]];
const CODE = [["otp", "totp", "2fa", "mfa", "tan", "ओटीपी"], [
  "onetimecode", "onetimepassword", "smscode", "textcode", "numberwesent", "codewesent", "numberwetexted", "verificationcode", "authenticationcode", "authenticatorcode", "confirmationcode", "securitycode", "logincode", "digitcode", "2facode", "ओटीपी", "सत्यापनकोड",
  "códigodeverificación", "codigodeverificacion", "códigodeseguridad", "bestätigungscode", "bestatigungscode", "sicherheitscode", "codedevérification", "codedeverification",
]];
/** "Enter the 6-digit number", "6 अंकों का कोड". */
const DIGITS = /(^|[^\p{N}])[4-8][\s-]*(digit|अंक)/iu;
/** Called a code and nothing else. */
const BARE_CODE = /^\P{L}*((please|enter|type|your|the|a|code|código|codigo|कोड|डालें)\P{L}*)*$/iu;
/** A short field is one for a code when it calls itself so, and not one of these. */
const SOME_CODE = [["code", "código", "codigo", "कोड"], []];
// Fields of an address, a bill or a team: "Year (4-digit)", "HSN code", "Invite code".
const OTHER_CODE = [["pin", "zip", "std", "year", "yyyy", "hsn", "sac", "gstin", "invite", "invitation", "referral"], ["postal", "postcode", "zipcode", "pincode", "countrycode", "areacode", "dialcode", "diallingcode", "discount", "coupon", "promo", "voucher", "gift", "productcode", "पिनकोड"]];
const ROBOT = [[], ["captcha", "notarobot", "charactersyousee", "charactersabove", "lettersyousee", "textfromtheimage", "कैप्चा"]];
const PAY_PATHS = ["checkout", "payment", "payments", "pay"];
const CAPTCHA = /^https:\/\/(www\.google\.com\/recaptcha|www\.recaptcha\.net\/recaptcha|([a-z0-9-]+\.)*hcaptcha\.com|challenges\.cloudflare\.com|([a-z0-9-]+\.)*(arkoselabs|funcaptcha|captcha-delivery)\.com)\//;
const PAYING = /^https:\/\/([a-z0-9-]+\.)*(stripe\.com|paypal\.com|razorpay\.com|adyen\.com|braintreegateway\.com|checkout\.com|payu\.in|juspay\.in|cashfree\.com)\//;

/** Why a page or a frame in it is the person's to deal with, as the program's word, or null. */
export function forPerson(rules, { url, parts, frames, solved, lost }) {
  const fields = parts.filter((p) => p.as === "field");
  const auto = (f) => f.autocomplete.toLowerCase().split(/\s+/);
  const called = (f, [words, pieces]) => f.names.some((n) => says(n, words, pieces));
  const typed = (f) => !["checkbox", "radio", "range", "color", "select", "hidden", "file"].includes(f.type);
  const fits = (f) => f.longest >= 4 && f.longest <= 8;
  const bare = (f) => f.names.some((n) => says(n, ...SOME_CODE) && BARE_CODE.test(n));
  const digits = (f) => !called(f, OTHER_CODE) && ((f.numeric && fits(f) && (!f.names.length || called(f, SOME_CODE))) || (bare(f) && (fits(f) || (f.numeric && f.longest === null))) || f.names.some((n) => DIGITS.test(n)));
  const boxes = fields.filter((f) => typed(f) && f.longest === 1).length >= 4 || fields.filter((f) => typed(f) && f.names.some((n) => /^\W*(enter |otp |code )?(digit|character)\W*\d/i.test(n))).length > 1;
  if (frames.some((f) => PAYING.test(f)) || fields.some((f) => auto(f).some((a) => a.startsWith("cc-")) || called(f, CARD))) return "person_payment";
  if (boxes || fields.some((f) => auto(f).includes("one-time-code") || (typed(f) && (called(f, CODE) || digits(f))))) return "person_code";
  if (fields.some((f) => f.type === "password" || auto(f).some((a) => a === "current-password" || a === "new-password"))) return "person_sign_in";
  // One that was solved stays on the page, and the invisible kind is on pages that ask nothing.
  if (fields.some((f) => called(f, ROBOT)) || (!solved && frames.some((f) => CAPTCHA.test(f) && !f.includes("size=invisible")))) return "person_captcha";
  // Nobody knows what is in the rest.
  if (lost) return "too_large";
  if (!/^https?:/i.test(url) || !refusePage(rules, url)) return null;
  return foldersOf(url).some((folder) => PAY_PATHS.includes(folder)) ? "person_payment" : "person_sign_in";
}

/** The name as the model gives it and the person is asked with: with the words of its row, where it has one. */
const labelOf = (p) => `${p.as === "field" ? (p.names[0] ?? p.type) : p.name}${p.row ? ` (in: ${p.row})` : ""}`;

/**
 * The text for the model. With `tree`, headings and images are marked, and links, buttons and fields stand there
 * with their number and name, as `click` and `fill` take them.
 */
export function textOf(rules, { parts, cut }, tree) {
  let out = "";
  const open = [];
  let named = 0; // inside of something whose name stands there already
  const put = (text) => (out += `${/\S/.test(out.slice(-1)) ? " " : ""}${text} `);
  const mark = (p, kind, name) => `${kind}${p.number ? ` ${p.number}` : ""} ${JSON.stringify(name)}${p.number && p.which ? `, ${p.which}` : ""}`;
  for (const p of parts) {
    if (p.as === "open") {
      const whole = tree && p.name !== undefined;
      open.push({ whole, close: tree || p.kind === "image" });
      if (named) void 0;
      else if (whole) put(`[${mark(p, p.kind, labelOf(p))}${p.disabled ? ", disabled" : ""}]`);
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
      const name = labelOf(p);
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
  if (labelOf(part) !== call.label || (part.which ?? null) !== (call.which ?? null) || part.changed) return "changed";
  if (field && refuseField(rules, part)) return "for_the_person";
  if (part.disabled) return "disabled";
  const tick = field && (part.type === "checkbox" || part.type === "radio");
  if (call.tool === "fill") return !field || tick ? "not_taken" : hasCard(call.text) ? "for_the_person" : null;
  if (field) return tick ? null : "disabled";
  if ([part.name, ...part.also].some((n) => refuseClick(rules, n))) return "person_payment";
  // A script of the page may still go anywhere, as with any button; then the tab is not given any more.
  const script = (to) => /^javascript:/i.test(to);
  if (part.file || [...part.to, ...part.near].some((to) => !script(to) && siteOf(to) !== site) || part.to.some((to) => isFile(rules, to))) return "other_site";
  return part.to.some((to) => !script(to) && refusePage(rules, to)) ? "person_sign_in" : null;
}
