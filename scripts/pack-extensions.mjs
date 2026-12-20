// Packs the optional programs (specs/extensions.md), each as one archive for one system, beside the disk image and
// the installer and never in them. The programs are built before:
//
//   cargo build --locked --release -p ks-code-browser -p ks-code-computer -p ks-code-voice [--features ks-code-browser/dev]
//   node scripts/pack-extensions.mjs prod|dev macos|windows <folder> [--sign <identity>] [--version <x.y.z>] [--only browser,voice]
//
// It prints the names of the archives. A DEV run packs all and writes SHA256SUMS beside them: that folder's files go
// into `archives` in the DEV app's data folder. A production run packs what IN_A_RELEASE names.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { TARGETS, notices } from "./licences.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const ALL = ["browser", "computer", "voice"];
/**
 * What a release offers. The others are not ready for a person: karya-voice has no engine, karya-computer does nothing
 * on Windows yet, and on the Mac it waits for the trial of whose permission it uses (specs/karya-computer.md). The app
 * says of them that this version has none.
 */
export const IN_A_RELEASE = { macos: ["browser"], windows: ["browser"] };
const SYSTEMS = { macos: "macos-arm64", windows: "windows-x64" };
/** On the Mac these two are apps of their own, as they need a permission of the system. */
const BUNDLES = { computer: "Karya Computer", voice: "Karya Voice" };

/** The public key that gives the DEV extension its ID. The private half was never stored. */
export const DEV_KEY = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAx3P+Bv4yxoOULEAoB0DHDh32mxasng08s8OGQWdWiATlcgmq3q3NN3XtvO5YZPVXnfZWjYNuyM/0S1/vBJFZ8+nPX94PtRlUQhCDDNgnm/KY3+s0f2KfHmytfIdWFek5wdFC3peRxyle9niApL3U3p0HZQTetYYH/Y8eWncotLBMzQTLg5HHP0KEG97Icay+xL36zYG6bPkjsD/TzlnR9UOav/cF5tOLQwK4NcErIMh9vN76C2uVZeZfYxyVit3VjZTN3csnMXsYY4CZ8lMS8r+7bh9C1zGzEbyQTeMIeS8WKT2mxm8rVaMJ25C7euWQlW1XVmOMqzIU8Eviuf1QPQIDAQAB";
export const DEV_ID = "gffbhfkmofjkpjjlmgbkjbfgbanffdab";

export const archiveName = (name, dev, version, system) => `karya-${name}${dev ? "-dev" : ""}-v${version}-${SYSTEMS[system]}.tar`;

/** The extension's files as the variant has them, without its tests: name -> bytes. */
export function chromeFiles(dev, from = join(root, "extensions/chrome")) {
  const files = new Map();
  const walk = (folder, at) => {
    for (const entry of readdirSync(folder, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
      if (entry.name === "test" || entry.name.startsWith(".")) continue;
      if (entry.isDirectory()) walk(join(folder, entry.name), `${at}${entry.name}/`);
      else if (entry.isFile()) files.set(at + entry.name, readFileSync(join(folder, entry.name)));
    }
  };
  walk(from, "");
  if (!dev) return files;
  const change = (file, what, to) => {
    const text = files.get(file).toString("utf8");
    if (text.split(what).length !== 2) throw new Error(`${file}: ${what} is not there once`);
    files.set(file, Buffer.from(text.replace(what, () => to)));
  };
  change("manifest.json", JSON.parse(files.get("manifest.json")).key, DEV_KEY);
  change("session.js", '"com.ks.code.browser"', '"com.ks.code.browser.dev"');
  for (const l of ["en", "hi"]) change(`_locales/${l}/messages.json`, '"message": "Karya Code"', '"message": "Karya Code DEV"');
  return files;
}

/** A plain tar: folders and files, no owner, no time. entries: [name, bytes or null for a folder, runs]. */
export function tar(entries) {
  const blocks = [];
  for (const [name, bytes, runs] of entries) {
    const path = bytes ? name : `${name}/`;
    if (Buffer.byteLength(path) > 100) throw new Error(`${path} is too long`);
    const head = Buffer.alloc(512);
    const size = bytes?.length ?? 0;
    head.write(path, 0);
    head.write(`${runs || !bytes ? "0000755" : "0000644"}\0`, 100);
    for (const at of [108, 116]) head.write("0000000\0", at);
    head.write(`${size.toString(8).padStart(11, "0")}\0`, 124);
    head.write("00000000000\0", 136);
    head.write("        ", 148);
    head.write(bytes ? "0" : "5", 156);
    head.write("ustar\x0000", 257);
    head.write(`${head.reduce((sum, b) => sum + b, 0).toString(8).padStart(6, "0")}\0 `, 148);
    blocks.push(head, bytes ?? Buffer.alloc(0), Buffer.alloc((512 - (size % 512)) % 512));
  }
  return Buffer.concat([...blocks, Buffer.alloc(1024)]);
}

const plist = (name, id, program, version) => `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>${name}</string>
  <key>CFBundleDisplayName</key><string>${name}</string>
  <key>CFBundleIdentifier</key><string>${id}</string>
  <key>CFBundleExecutable</key><string>${program}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHumanReadableCopyright</key><string>Copyright (c) 2026 Kumar Sumit. MIT License.</string>
</dict></plist>
`;

const run = (...command) => execFileSync(command[0], command.slice(1), { cwd: root, stdio: ["ignore", "ignore", "inherit"] });

/** Lays one extension out in a folder, signs it on the Mac, and gives what goes into its archive. */
function layOut(name, { dev, system, version, sign, programs, folder }) {
  const program = `karya-${name}`;
  const built = readFileSync(join(programs, program + (system === "windows" ? ".exe" : "")));
  if (name === "browser" && built.includes(DEV_ID) !== dev) throw new Error(`${program} is not the ${dev ? "DEV" : "production"} variant`);
  if (/vcruntime\d+\.dll/i.test(built.toString("latin1"))) throw new Error(`${program} needs the Visual C++ runtime`);
  const put = (path, bytes, runs = false) => {
    mkdirSync(dirname(join(folder, path)), { recursive: true });
    writeFileSync(join(folder, path), bytes);
    if (runs) chmodSync(join(folder, path), 0o755);
  };
  const id = `com.ks.code.${name}${dev ? ".dev" : ""}`;
  const title = BUNDLES[name] && `${BUNDLES[name]}${dev ? " DEV" : ""}`;
  if (system === "windows") put(`${program}.exe`, built, true);
  else if (title) {
    put(`${title}.app/Contents/MacOS/${program}`, built, true);
    put(`${title}.app/Contents/Info.plist`, plist(title, id, program, version));
    run("plutil", "-lint", "-s", join(folder, `${title}.app/Contents/Info.plist`));
    run("sh", "scripts/mac/sign-app.sh", join(folder, `${title}.app`), sign);
  } else {
    put(program, built, true);
    const own = sign === "-" ? [] : ["-r", `=designated => identifier "${id}" and certificate leaf = H"${sign.toLowerCase()}"`];
    run("codesign", "--force", "--options", "runtime", "--timestamp=none", "--sign", sign, "-i", id, ...own, join(folder, program));
    run("codesign", "--verify", "--strict", join(folder, program));
  }
  if (name === "browser") for (const [file, bytes] of chromeFiles(dev)) put(`browser-extension/${file}`, bytes);
  put("LICENSE.txt", readFileSync(join(root, "LICENSE")));
  put("THIRD-PARTY-LICENSES.txt", notices(TARGETS[system], [`ks-code-${name}`]));
  put("about.json", `${JSON.stringify({ name: program, version })}\n`);
  const entries = [];
  const walk = (at) => {
    for (const entry of readdirSync(join(folder, at), { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
      const path = at ? `${at}/${entry.name}` : entry.name;
      if (entry.isDirectory()) {
        entries.push([path, null]);
        walk(path);
      } else if (entry.isFile()) entries.push([path, readFileSync(join(folder, path)), /(^|\/)karya-[a-z]+(\.exe)?$/.test(path)]);
      else throw new Error(`${path} is no plain file`);
    }
  };
  walk("");
  return entries;
}

export function pack({ dev, system, out, version, sign = "-", only, programs = join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "release") }) {
  mkdirSync(out, { recursive: true });
  const names = only ?? (dev ? ALL : IN_A_RELEASE[system]);
  for (const n of names) if (!ALL.includes(n)) throw new Error(`no extension is called ${n}`);
  const made = names.map((name) => {
    const folder = mkdtempSync(join(tmpdir(), "karya-pack-"));
    try {
      const file = archiveName(name, dev, version, system);
      writeFileSync(join(out, file), tar(layOut(name, { dev, system, version, sign, programs, folder })));
      return file;
    } finally {
      rmSync(folder, { recursive: true });
    }
  });
  if (dev) writeFileSync(join(out, "SHA256SUMS"), made.map((f) => `${createHash("sha256").update(readFileSync(join(out, f))).digest("hex")}  ${f}\n`).join(""));
  return made;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [variant, system, out, ...rest] = process.argv.slice(2);
  const options = Object.fromEntries(rest.flatMap((w, n) => (n % 2 ? [] : [[w, rest[n + 1]]])));
  const known = ["--sign", "--version", "--only"];
  if (!["prod", "dev"].includes(variant) || !SYSTEMS[system] || !out || rest.length % 2 || Object.keys(options).some((o) => !known.includes(o))) {
    console.error("usage: node scripts/pack-extensions.mjs prod|dev macos|windows <folder> [--sign <identity>] [--version <x.y.z>] [--only <names>]");
    process.exit(2);
  }
  const version = options["--version"] ?? /^version = "(.+)"$/m.exec(readFileSync(join(root, "Cargo.toml"), "utf8"))[1];
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error(`"${version}" is no version`);
  const made = pack({ dev: variant === "dev", system, out, version, sign: options["--sign"] || "-", only: options["--only"]?.split(",") });
  console.error(made.map((f) => `${basename(f)}: ${statSync(join(out, f)).size} bytes`).join("\n"));
  console.log(made.join(" "));
}
