// Packs the optional programs (specs/extensions.md), each as one archive for one system, beside the disk image and
// the installer and never in them. The programs are built before:
//
//   cargo build --locked --release -p ks-code-browser -p ks-code-computer -p ks-code-connected -p ks-code-codesweep -p ks-code-voice [--features ks-code-browser/dev,ks-code-computer/dev]
//   node scripts/pack-archives.mjs prod|dev macos|windows <folder> [--sign <identity>] [--only browser,voice,connected,codesweep]
//
// It prints the names of the archives. A DEV run packs all and writes SHA256SUMS beside them: that folder's files go
// into `archives` in the DEV app's data folder. A production run packs what src/extensions.rs
// offers, which may be nothing: it then prints an empty line.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { TARGETS, notices } from "./licences.mjs";
import { pack as packChrome } from "./pack-extension.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const ALL = ["browser", "computer", "voice", "connected", "codesweep"];
/** What a release offers: the two lines of the app, which says why (src/extensions.rs). */
const offered = (line) => {
  const [, list] = new RegExp(`^pub const ${line}: &\\[Kind\\] = &\\[(.*)\\];$`, "m").exec(readFileSync(join(root, "src/extensions.rs"), "utf8"));
  return list.split(",").filter((kind) => kind.trim()).map((kind) => kind.trim().replace(/^Kind::/, "").toLowerCase());
};
export const IN_A_RELEASE = { macos: offered("ON_THE_MAC"), windows: offered("ON_WINDOWS") };
const SYSTEMS = { macos: "macos-arm64", windows: "windows-x64" };
/** On the Mac this one is an app of its own, as it needs a permission of the system. So is karya-computer, which
 *  scripts/mac/make-computer-app.sh makes and signs. */
const BUNDLES = { voice: "Karya Voice" };

export const archiveName = (name, dev, version, system) => `karya-${name}${dev ? "-dev" : ""}-v${version}-${SYSTEMS[system]}.tar`;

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

/** What the system shows when karya-voice wants the microphone; the .lproj folders have it in each language. */
const MICROPHONE = `
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>NSMicrophoneUsageDescription</key><string>Your speech is turned into text on this Mac, only while you dictate. It is not kept and not sent anywhere.</string>`;
const plist = (name, id, program, version, more = "") => `<?xml version="1.0" encoding="UTF-8"?>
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
  <key>LSUIElement</key><true/>${more}
  <key>NSHumanReadableCopyright</key><string>Copyright (c) 2026 Kumar Sumit. MIT License.</string>
</dict></plist>
`;

/** Which names the DEV variant of the browser helper has (specs/karya-browser.md). */
const DEV = JSON.parse(readFileSync(join(root, "extensions/chrome/dev.json"), "utf8"));
const RELEASED = JSON.parse(readFileSync(join(root, "extensions/chrome/test/cases.json"), "utf8")).extension_id;
/** It has to hold the ID of its own variant and not the other: a program in which neither is found is refused too. */
export const isVariant = (built, dev) => built.includes(dev ? DEV.id : RELEASED) && !built.includes(dev ? RELEASED : DEV.id);

const run = (...command) => execFileSync(command[0], command.slice(1), { cwd: root, stdio: ["ignore", "ignore", "inherit"] });

/** Lays one extension out in a folder, signs it on the Mac, and gives what goes into its archive. */
function layOut(name, { dev, system, version, sign, programs, folder }) {
  const program = `karya-${name}`;
  const built = readFileSync(join(programs, program + (system === "windows" ? ".exe" : "")));
  if (name === "browser" && !isVariant(built, dev)) throw new Error(`${program} is not the ${dev ? "DEV" : "production"} variant`);
  if (name === "voice" && !dev && !built.includes("ggml")) throw new Error(`${program} has no engine (feature ks-code-voice/engine)`);
  if (/vcruntime\d+\.dll/i.test(built.toString("latin1"))) throw new Error(`${program} needs the Visual C++ runtime`);
  const put = (path, bytes, runs = false) => {
    mkdirSync(dirname(join(folder, path)), { recursive: true });
    writeFileSync(join(folder, path), bytes);
    if (runs) chmodSync(join(folder, path), 0o755);
  };
  const id = name === "browser" && dev ? DEV.host : `com.ks.code.${name}${dev ? ".dev" : ""}`;
  const title = BUNDLES[name] && `${BUNDLES[name]}${dev ? " DEV" : ""}`;
  if (system === "windows") put(`${program}.exe`, built, true);
  else if (name === "computer") run("sh", "scripts/mac/make-computer-app.sh", folder, dev ? "dev" : "release", sign, join(programs, program));
  else if (title) {
    put(`${title}.app/Contents/MacOS/${program}`, built, true);
    const ours = "crates/ks-code-voice/mac";
    const voice = name === "voice";
    put(`${title}.app/Contents/Info.plist`, plist(title, id, program, version, voice ? MICROPHONE : ""));
    if (voice) for (const l of ["en", "hi"]) put(`${title}.app/Contents/Resources/${l}.lproj/InfoPlist.strings`, readFileSync(join(root, ours, `${l}.lproj/InfoPlist.strings`)));
    run("plutil", "-lint", "-s", join(folder, `${title}.app/Contents/Info.plist`));
    run("sh", "scripts/mac/sign-app.sh", join(folder, `${title}.app`), sign, ...(voice ? [`${ours}/entitlements.plist`] : []));
  } else {
    put(program, built, true);
    const own = sign === "-" ? [] : ["-r", `=designated => identifier "${id}" and certificate leaf = H"${sign.toLowerCase()}"`];
    run("codesign", "--force", "--options", "runtime", "--timestamp=none", "--sign", sign, "-i", id, ...own, join(folder, program));
    run("codesign", "--verify", "--strict", join(folder, program));
  }
  if (name === "browser") packChrome(join(folder, "browser-extension"), dev);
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
  const known = ["--sign", "--only"];
  if (!["prod", "dev"].includes(variant) || !SYSTEMS[system] || !out || rest.length % 2 || Object.keys(options).some((o) => !known.includes(o))) {
    console.error("usage: node scripts/pack-archives.mjs prod|dev macos|windows <folder> [--sign <identity>] [--only <names>]");
    process.exit(2);
  }
  const version = /^version = "(.+)"$/m.exec(readFileSync(join(root, "Cargo.toml"), "utf8"))[1];
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error(`"${version}" is no version`);
  const made = pack({ dev: variant === "dev", system, out, version, sign: options["--sign"] || "-", only: options["--only"]?.split(",") });
  console.error(made.length === 0 ? "This release offers no extensions." : made.map((f) => `${basename(f)}: ${statSync(join(out, f)).size} bytes`).join("\n"));
  console.log(made.join(" "));
}
