// The licences of every crate, read from Cargo's own data (specs/dependencies.md).
//
//   node scripts/licences.mjs check                    shipped, build-only and test-only crates, each
//                                                      group on its own; one that is not allowed fails
//   node scripts/licences.mjs notices macos|windows [package]...
//                                                      the texts that go with the app on that system, or
//                                                      with these packages of the workspace
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
/** The programs in the disk image and the installer: the app, its command and the log helper (`default-members`). */
export const APP = ["ks-code", "ks-code-cli", "ks-code-logs"];
export const TARGETS = { macos: "aarch64-apple-darwin", windows: "x86_64-pc-windows-msvc" };
const ALLOWED = new Set(["0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0", "ISC", "MIT", "MIT-0", "Unicode-3.0", "Unlicense", "Zlib"]);
/** MPL-2.0 asks only that its own files stay open; both crates are used unchanged. */
const ALLOWED_FOR = { "option-ext": "MPL-2.0", cbindgen: "MPL-2.0" };

/** Whether a licence expression can be met with allowed licences. Old ones write "/" for OR. */
export function allowed(expression, extra = null) {
  const words = (expression ?? "").replaceAll("/", " OR ").match(/[()]|[^\s()]+/g) ?? [];
  let at = 0;
  const any = () => { let ok = all(); while (words[at] === "OR") { at++; ok = all() || ok; } return ok; };
  const all = () => { let ok = one(); while (words[at] === "AND") { at++; ok = one() && ok; } return ok; };
  const one = () => {
    const word = words[at++];
    if (word === "(") { const ok = any(); return words[at++] === ")" && ok; }
    // An exception only gives more freedom, but none is in the list: the plain licence has to do.
    if (words[at] === "WITH") { at += 2; return false; }
    return ALLOWED.has(word) || (extra !== null && word === extra);
  };
  return words.length > 0 && any() && at === words.length;
}

const cargo = (...args) => execFileSync("cargo", args, { cwd: root, encoding: "utf8", maxBuffer: 256 << 20 });

function crates(edges, target, features = [], of = ["--workspace"]) {
  const lines = cargo("tree", "--locked", ...of, "--edges", edges, "--target", target, "--prefix", "none", "--format", "{p}", ...features).split("\n");
  return new Set(lines.map((l) => /^(\S+) v(\S+)/.exec(l)).filter(Boolean).map((m) => `${m[1]} ${m[2]}`));
}

export const metadataArgs = (target = null) => ["metadata", "--locked", "--format-version", "1", ...(target ? ["--filter-platform", target] : [])];
const packages = (target = null) => new Map(JSON.parse(cargo(...metadataArgs(target))).packages.map((p) => [`${p.name} ${p.version}`, p]));
const both = (edges, ...features) => new Set(Object.values(TARGETS).flatMap((t) => [...crates(edges, t, features)]));
const without = (set, ...others) => [...set].filter((k) => !others.some((o) => o.has(k)));

function check() {
  const known = packages();
  const shipped = both("normal");
  const build = both("normal,build");
  const tests = both("normal,build,dev", "--features", "ks-selftest");
  let bad = 0;
  for (const [what, group] of [["shipped", [...shipped]], ["only for building", without(build, shipped)], ["only for tests", without(tests, build)]]) {
    const count = new Map();
    for (const key of group.sort()) {
      const { name, license } = known.get(key);
      count.set(license, (count.get(license) ?? 0) + 1);
      if (allowed(license, ALLOWED_FOR[name])) continue;
      bad++;
      console.error(`::error::${key} (${what}): the licence ${license ?? "is not stated"} is not allowed`);
    }
    console.log(`${group.length} crates ${what}: ${[...count].sort((a, b) => b[1] - a[1]).map(([l, n]) => `${n} ${l}`).join(", ")}`);
  }
  return bad ? 1 : 0;
}

/** The texts to give along with the app: each crate, its licence and its own licence files. */
export function notices(target, names = []) {
  const known = packages(target);
  const of = names.length ? names : APP;
  const texts = new Map();
  const list = [];
  for (const key of [...crates("normal", target, [], of.flatMap((n) => ["--package", n]))].sort()) {
    const p = known.get(key);
    const folder = dirname(p.manifest_path);
    // A crate of this workspace that is only a dependency here brings its name, not the notes of its own
    // program: the app speaks to the dictation helper, whose engine and models are not in the app.
    if (p.source == null && folder !== root && !of.includes(p.name)) {
      list.push(`${key}\n    Licence: ${p.license}`);
      continue;
    }
    list.push(`${key}\n    Licence: ${p.license}\n    Source: ${p.repository ?? `https://crates.io/crates/${p.name}`}`);
    for (const file of readdirSync(folder).filter((f) => /^(licen[cs]e|copying|unlicense|notice)/i.test(f)).sort()) {
      let text;
      try { text = readFileSync(join(folder, file), "utf8").replaceAll("\r", "").trim(); } catch { continue; /* a folder */ }
      texts.set(text, [...(texts.get(text) ?? []), key]);
    }
  }
  const parts = [...texts].map(([text, of]) => `${"=".repeat(80)}\n${of.join(", ")}\n\n${text}\n`);
  return `${names.length ? "This extension of Karya Code" : "Karya Code"} is made with the open source software listed here. ${names.length ? "" : "SQLite, also in it, is in the public\ndomain. "}Crates without a licence text of their own state their licence in the list; the texts of
these licences are below, with other crates.

${list.join("\n")}

${parts.join("\n")}`;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [what, system, ...names] = process.argv.slice(2);
  if (what === "check") process.exitCode = check();
  else if (what === "notices" && TARGETS[system]) process.stdout.write(notices(TARGETS[system], names));
  else {
    console.error("usage: node scripts/licences.mjs check | notices macos|windows [package]...");
    process.exitCode = 2;
  }
}
