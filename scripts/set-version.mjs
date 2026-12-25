// Writes the version of a release tag into Cargo.toml and Cargo.lock. Run only by the release workflow,
// on a fresh checkout; the repository keeps the placeholder 0.0.0.
//
//   node scripts/set-version.mjs <tag> [root]      v1.2.3, mac-v1.3.0, windows-v1.4.0
//
// Both files are checked before one is written: each must still hold the placeholder.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export function versionOf(tag) {
  const m = /^(?:(?:mac|windows)-)?v((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))$/.exec(tag ?? "");
  if (!m) throw new Error(`"${tag}" is not a release tag (vX.Y.Z, mac-vX.Y.Z or windows-vX.Y.Z)`);
  return m[1];
}

/** The workspace's own crates: each takes the version of the workspace (scripts/test/release.test.mjs). */
export const CRATES = ["ks-code", "ks-code-browser", "ks-code-cli", "ks-code-computer", "ks-code-connected", "ks-code-connected-wire", "ks-code-core", "ks-code-logs", "ks-code-codesweep", "ks-code-voice", "ks-code-voice-wire"];

const PLACES = {
  "Cargo.toml": [/^(\[workspace\.package\]\r?\nversion = ")0\.0\.0(")/m],
  "Cargo.lock": CRATES.map((name) => new RegExp(`^(name = "${name}"\\r?\\nversion = ")0\\.0\\.0(")`, "m")),
};

export function setVersion(tag, root) {
  const version = versionOf(tag);
  const out = Object.entries(PLACES).map(([name, places]) => {
    const file = join(root, name);
    let text = readFileSync(file, "utf8");
    for (const place of places) {
      if (!place.test(text)) throw new Error(`${name}: no placeholder 0.0.0 for ${place}`);
      text = text.replace(place, `$1${version}$2`);
    }
    return [file, text];
  });
  for (const [file, text] of out) writeFileSync(file, text);
  return version;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [tag, root = join(dirname(fileURLToPath(import.meta.url)), "..")] = process.argv.slice(2);
  try {
    console.log(`version ${setVersion(tag, root)}`);
  } catch (e) {
    console.error(`set-version: ${e.message}`);
    process.exit(1);
  }
}
