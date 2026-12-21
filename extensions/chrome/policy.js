// The same rules as `crates/ks-code-browser/src/policy.rs`, here where the page is. Pure: no `chrome`, no page.
// Both are tested with `test/cases.json`.

const LONGEST_URL = 2048;

/** `https://example.com` of an address, or null for what is no site for a model. Nothing is repaired. */
export function siteOf(url) {
  if (typeof url !== "string" || url.length > LONGEST_URL || /[^\x21-\x7e]|\\/.test(url)) return null;
  const m = /^(https?):\/\/([a-z0-9.-]+)(?::(\d{1,5}))?(?=[/?#]|$)/i.exec(url);
  if (!m) return null;
  const [scheme, host] = [m[1].toLowerCase(), m[2].toLowerCase()];
  const here = host === "localhost" || host === "127.0.0.1";
  if (scheme === "http" && !here) return null;
  const labels = host.split(".");
  const good = host.length <= 253 && labels.length > 1 && /^[a-z]/.test(labels.at(-1)) && labels.every((l) => /^(?!-)[a-z0-9-]{1,63}$/.test(l) && !l.endsWith("-"));
  if (!good && !here) return null;
  const usual = scheme === "https" ? 443 : 80;
  const port = m[3] === undefined ? usual : Number(m[3]);
  if (port < 1 || port > 65535) return null;
  return port === usual ? `${scheme}://${host}` : `${scheme}://${host}:${port}`;
}

/** What Chrome is asked for: the site alone. Chrome's own permission knows no port; our list does. */
export const patternOf = (site) => `${site.replace(/:\d+$/, "")}/*`;

export function refuseSite(rules, site) {
  const host = site.replace(/^https?:\/\//, "").replace(/:\d+$/, "");
  return (
    rules.domains.some((d) => host === d || host.endsWith(`.${d}`)) ||
    host.split(".").some((label) => rules.host_labels.includes(label) || label.split("-").some((part) => rules.host_ends.some((e) => part.startsWith(e) || part.endsWith(e))))
  );
}

/** The first two folders of an address, as a server reads them: with signs written as numbers, and ways up, undone. */
export function foldersOf(url) {
  let path = url.split("/").slice(3).join("/").split(/[?#]/)[0];
  for (let was = null; was !== path; ) {
    was = path;
    path = path.replace(/%([0-7][0-9a-f])/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
  }
  const folders = [];
  for (const part of path.toLowerCase().split(/[/\\]/)) {
    const folder = part.split(";")[0];
    if (folder === "..") folders.pop();
    else if (folder && folder !== ".") folders.push(folder);
  }
  return folders.slice(0, 2).map((f) => f.split(".")[0]);
}

export function refusePage(rules, url) {
  const site = siteOf(url);
  return !site || refuseSite(rules, site) || foldersOf(url).some((folder) => rules.paths.includes(folder));
}

/** What the browser would put on the disk, by the end of its address. A server may send any other address so too. */
export const isFile = (rules, url) => rules.files.includes(/\.([a-z0-9]+)$/i.exec(url.split(/[?#]/)[0].split("/").slice(3).join("/"))?.[1].toLowerCase());

/** In one spelling: without the dot below a Hindi letter, which many leave out, and without signs that nobody sees. */
const plain = (text) => text.normalize("NFD").replace(/[\u093c\u00ad\u034f\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u2069\ufeff]/g, "").normalize("NFC");

/** `words` as whole words, `parts` anywhere when all between the words is left out. */
export function says(text, words, parts) {
  const split = plain(text).replace(/([a-z])(?=[A-Z])/g, "$1 ").toLowerCase();
  const joined = split.replace(/[\s._-]/g, "");
  return split.split(/[^\p{Alphabetic}\p{N}]/u).some((w) => words.includes(w)) || parts.some((p) => joined.includes(p));
}

/** `field`: its `type`, `autocomplete`, and in `names` its name, id, label and placeholder. */
export function refuseField(rules, { type = "", autocomplete = "", names = [] }) {
  return (
    rules.field_types.includes(type.toLowerCase()) ||
    autocomplete.toLowerCase().split(/\s+/).some((w) => w.startsWith("cc-") || rules.field_autocomplete.includes(w)) ||
    names.some((n) => says(n, rules.field_words, rules.field_parts))
  );
}

/** The words, lower case, with the signs of Hindi that are no letters of their own. */
const wordsIn = (text) => plain(text).replace(/([a-z])(?=[A-Z])/g, "$1 ").toLowerCase().split(/[^\p{Alphabetic}\p{N}\u0900-\u097f]/u).filter(Boolean);

/** Where whole words one after another, written together, are one of `phrases`: "Top up", "TopUp", "TOPUP". */
function phraseIn(words, phrases) {
  for (let i = 0; i < words.length; i++) {
    let joined = "";
    for (let j = i; j < words.length && joined.length <= 40; j++) {
      joined += words[j];
      if (phrases.includes(joined)) return [i, j + 1];
    }
  }
  return null;
}

/** A button that pays, also by an amount: "Send ₹500". What only names a topic, as "Payment methods", does not count. */
export function refuseClick(rules, label) {
  let [words, rest] = [wordsIn(label), label];
  for (let at; (at = phraseIn(words, rules.click_not)); rest = words.join(" ")) words = [...words.slice(0, at[0]), ...words.slice(at[1])];
  return says(rest, rules.click_words, rules.click_parts) || phraseIn(words, rules.click_phrases) !== null || (/[₹$€£¥]/.test(label) && /[0-9]/.test(label) && says(label, rules.amount_words, []));
}

/** A number like that of a payment card: 13 to 19 digits, perhaps in groups, whose check digit is right. */
export function hasCard(text) {
  return (text.match(/\d(?:[ -]?\d)*/g) ?? []).some((run) => {
    const digits = [...run.replace(/\D/g, "")].map(Number).reverse();
    const sum = digits.reduce((s, d, i) => s + (i % 2 ? Math.floor((d * 2) / 10) + ((d * 2) % 10) : d), 0);
    return digits.length >= 13 && digits.length <= 19 && sum > 0 && sum % 10 === 0;
  });
}
