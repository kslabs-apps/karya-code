// Puts the Chrome extension into a folder as Chrome loads it (specs/karya-browser.md): without its tests, with the
// version of Cargo.toml.
//
//   node scripts/pack-extension.mjs [--dev] <new folder>      --dev: the DEV extension, for the DEV program
import { cpSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const HOST = "com.ks.code.browser";
/** What is not for Chrome. */
const OURS = ["test", "dev.json"];

/** The folder must not be there: nothing old stays in it, and nothing of anybody's is written over. */
export function pack(to, dev = false) {
  const from = join(root, "extensions/chrome");
  mkdirSync(to);
  for (const name of readdirSync(from)) if (!OURS.includes(name) && !name.startsWith(".")) cpSync(join(from, name), join(to, name), { recursive: true });
  const change = (file, how) => writeFileSync(join(to, file), how(readFileSync(join(to, file), "utf8")));
  const json = (how) => (text) => `${JSON.stringify(how(JSON.parse(text)), null, 2)}\n`;
  const version = /^\[workspace\.package\]\r?\nversion = "([\d.]+)"/m.exec(readFileSync(join(root, "Cargo.toml"), "utf8"))[1];
  change("manifest.json", json((m) => ({ ...m, version })));
  if (!dev) return;
  const { key, host } = JSON.parse(readFileSync(join(from, "dev.json"), "utf8"));
  change("manifest.json", json((m) => ({ ...m, key })));
  change("session.js", (text) => {
    if (text.split(`"${HOST}"`).length !== 2) throw new Error(`session.js must name ${HOST} once`);
    return text.replace(`"${HOST}"`, `"${host}"`);
  });
  for (const language of readdirSync(join(to, "_locales"))) change(`_locales/${language}/messages.json`, json((m) => ({ ...m, name: { message: `${m.name.message} DEV` } })));
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const args = process.argv.slice(2);
  const [to, more] = args.filter((a) => a !== "--dev");
  if (!to || more || to.startsWith("-")) {
    console.error("usage: node scripts/pack-extension.mjs [--dev] <new folder>");
    process.exit(2);
  }
  pack(to, args.includes("--dev"));
  console.log(to);
}
