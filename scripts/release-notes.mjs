// Prints the release notes of a tag: its section of CHANGELOG.md, then how to install the files.
//
//   node scripts/release-notes.mjs <tag> [--own --ks-utility <ver> --signing <text>]
//
// The section is "## [0.2.0] - date", for one system "## [macOS 0.3.0] - date" or
// "## [Windows 0.4.0] - date".
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { versionOf } from "./set-version.mjs";

export function notes(changelog, tag, opts = {}) {
  const version = versionOf(tag);
  const heading = `${tag.startsWith("mac-") ? "macOS " : tag.startsWith("windows-") ? "Windows " : ""}${version}`;
  const lines = changelog.replaceAll("\r", "").split("\n");
  let start = lines.findIndex((l) => l.startsWith(`## [${heading}]`));
  if (start < 0 && heading !== version) {
    start = lines.findIndex((l) => l.startsWith(`## [${version}]`));
  }
  if (start < 0) {
    throw new Error(`CHANGELOG.md has no section for ${heading}${heading !== version ? ` or ${version}` : ""}`);
  }
  const length = lines.slice(start + 1).findIndex((l) => l.startsWith("## "));
  const section = lines.slice(start + 1, length < 0 ? undefined : start + 1 + length).join("\n").trim();
  const install = [];
  if (!tag.startsWith("windows-")) install.push(`- **macOS** (Apple silicon, macOS 13 or later): open \`ks-code-v${version}-macos-arm64.dmg\` and drag Karya Code into Applications. The app is not signed by Apple: open it once, then allow it in System Settings › Privacy & Security › Open Anyway.`);
  if (!tag.startsWith("mac-")) install.push(`- **Windows** (x64, Windows 10 1903 or later): open \`ks-code-v${version}-windows-x64.msi\`. It installs for your user only, without administrator rights. The installer is not signed: if SmartScreen asks, choose More info › Run anyway.`);

  if (opts.buildPlace === "own") {
    const ksUtility = opts.ksUtility || "unknown";
    const signingLines = String(opts.signing || "")
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter(Boolean)
      .map((l) => `- ${l}`);
    return `${section}

### Install

${install.join("\n")}

---
Built on ks-utility ${ksUtility}.
${signingLines.length ? `${signingLines.join("\n")}\n` : ""}- Built on our own computers, checked with \`SHA256SUMS\` and its signature (\`SHA256SUMS.sig\`).
`;
  }

  return `${section}

### Install

${install.join("\n")}

Every file has a build provenance attestation: \`gh attestation verify <file> -R kslabs-apps/karya-code --signer-workflow kslabs-apps/ks-utility/.github/workflows/tauri-app-release-publish.yml\`.
`;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [tag, ...rest] = process.argv.slice(2);
  const opts = {};
  for (let i = 0; i < rest.length; i++) {
    if (rest[i] === "--own") opts.buildPlace = "own";
    else if (rest[i] === "--ks-utility") opts.ksUtility = rest[++i] ?? "";
    else if (rest[i] === "--signing") opts.signing = rest[++i] ?? "";
    else {
      console.error(`unknown argument: ${rest[i]}`);
      process.exit(2);
    }
  }
  const changelog = join(dirname(fileURLToPath(import.meta.url)), "..", "CHANGELOG.md");
  process.stdout.write(notes(readFileSync(changelog, "utf8"), tag, opts));
}
