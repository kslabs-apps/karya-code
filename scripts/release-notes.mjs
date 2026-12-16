// Prints the release notes of a tag: its section of CHANGELOG.md, then how to install the files.
//
//   node scripts/release-notes.mjs <tag>        v0.2.0, mac-v0.3.0, windows-v0.4.0
//
// The section is "## [0.2.0] - date", for one system "## [macOS 0.3.0] - date" or
// "## [Windows 0.4.0] - date".
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { versionOf } from "./set-version.mjs";

export function notes(changelog, tag) {
  const version = versionOf(tag);
  const heading = `${tag.startsWith("mac-") ? "macOS " : tag.startsWith("windows-") ? "Windows " : ""}${version}`;
  const lines = changelog.replaceAll("\r", "").split("\n");
  const start = lines.findIndex((l) => l.startsWith(`## [${heading}]`));
  if (start < 0) throw new Error(`CHANGELOG.md has no section for ${heading}`);
  const length = lines.slice(start + 1).findIndex((l) => l.startsWith("## "));
  const section = lines.slice(start + 1, length < 0 ? undefined : start + 1 + length).join("\n").trim();
  const install = [];
  if (!tag.startsWith("windows-")) install.push(`- **macOS** (Apple silicon, macOS 13 or later): open \`ks-code-v${version}-macos-arm64.dmg\` and drag Karya Code into Applications. The app is not signed by Apple: open it once, then allow it in System Settings › Privacy & Security › Open Anyway.`);
  if (!tag.startsWith("mac-")) install.push(`- **Windows** (x64, Windows 10 1903 or later): open \`ks-code-v${version}-windows-x64.msi\`. It installs for your user only, without administrator rights. The installer is not signed: if SmartScreen asks, choose More info › Run anyway.`);
  return `${section}

### Install

${install.join("\n")}

Every file has a build provenance attestation: \`gh attestation verify <file> -R kslabs-apps/karya-code --signer-workflow kslabs-apps/ks-utility/.github/workflows/tauri-app-release-publish.yml\`.
`;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const changelog = join(dirname(fileURLToPath(import.meta.url)), "..", "CHANGELOG.md");
  process.stdout.write(notes(readFileSync(changelog, "utf8"), process.argv[2]));
}
