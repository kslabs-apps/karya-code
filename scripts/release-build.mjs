#!/usr/bin/env node
// Local release builder for Karya Code on the owner's own Mac and Windows PC
// (Spec 23 §4 pts 1-3, 6 & §4a). Pure Node standard library + ks-core's parseSums.
//
//   node scripts/release-build.mjs preflight [--repo <dir>] [--commit <sha>]
//   node scripts/release-build.mjs build --version <X.Y.Z> --commit <sha> --platform macos|windows|all --variant prod|dev [--work <dir>] [--win-host win-test] [--keychain ks-release] [--identity "KS Suite Mac Signing"] [--ref-app "/Applications/Karya Code.app"]
//   node scripts/release-build.mjs checksums --files <dir> --meta <dir>
//   node scripts/release-build.mjs verify-draft --tag <tag> --platform mac|windows|all --files <dir> [--repo <owner/repo>] [--sha <sha>] [--expected-files-sha256 <hex>]
//   node scripts/release-build.mjs upload-draft --repo <owner/repo> --tag <tag> --title <title> --notes <file> --files <dir> --meta <dir>
//   node scripts/release-build.mjs verify-cert --keychain-sha256 <hex> (--app-sha256 <hex> | --app <path>)
//   node scripts/release-build.mjs check-workflows --run <run.json> [--expected-sha <sha>]
//   node scripts/release-build.mjs plan --version <X.Y.Z> --commit <sha> --os macos|windows [--work <dir>]
//   node scripts/release-build.mjs dry-run
//
// Never prints signing secrets, private keys, or keychain passwords.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statfsSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseSums } from "../node_modules/ks-utility/typescript/tools/release-verify.mjs";

export const MIN_FREE_DISK_BYTES = 20 * 1024 * 1024 * 1024; // 20 GB
const HEX_64 = /^[0-9a-f]{64}$/;
const HEX_40 = /^[0-9a-f]{40}$/;
const IGNORED_META_FILES = new Set(["SHA256SUMS", "SHA256SUMS.sig", "files-sha256"]);
const GIT_BASH_WIN = "C:\\Program Files\\Git\\bin\\bash.exe";

export const normalizeHex = (value) => (value ?? "").replace(/[:\s]/g, "").toLowerCase();

export const sha256Bytes = (bytes) => createHash("sha256").update(bytes).digest("hex");

export const sha256File = (filePath) => sha256Bytes(readFileSync(filePath));

/** Canonical `<hex>  <filename>\n` sorted deterministically (LC_ALL=C code-unit order). */
export function buildSumsText(filesDir) {
  const names = readdirSync(filesDir)
    .filter((f) => !IGNORED_META_FILES.has(f))
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  if (names.length === 0) throw new Error(`no release files found in ${filesDir}`);
  return `${names.map((f) => `${sha256File(join(filesDir, f))}  ${f}`).join("\n")}\n`;
}

/** SHA-256 of the canonical SHA256SUMS text (pinned in device-round and publish-own). */
export const computeFilesDigest = (sumsText) => sha256Bytes(Buffer.from(sumsText, "utf8"));

/** Writes `SHA256SUMS` and `files-sha256` into `metaDir`, returning `{ sumsText, filesSha256 }`. */
export function writeChecksums(filesDir, metaDir) {
  mkdirSync(metaDir, { recursive: true });
  const sumsText = buildSumsText(filesDir);
  const filesSha256 = computeFilesDigest(sumsText);
  writeFileSync(join(metaDir, "SHA256SUMS"), sumsText, "utf8");
  writeFileSync(join(metaDir, "files-sha256"), `${filesSha256}\n`, "utf8");
  return { sumsText, filesSha256 };
}

/**
 * Expected primary installer filenames for a release tag/platform (extensions may accompany them).
 */
export function expectedPrimaryFiles(tag, platform = "all") {
  const m = /^(?:(mac|windows)-)?v(\d+\.\d+\.\d+)$/.exec(tag ?? "");
  if (!m) throw new Error(`invalid release tag: ${tag}`);
  const ver = m[2];
  const plat = m[1] ?? platform;
  const out = [];
  if (plat !== "windows") out.push(`ks-code-v${ver}-macos-arm64.dmg`);
  if (plat !== "mac" && plat !== "macos") out.push(`ks-code-v${ver}-windows-x64.msi`);
  return out;
}

/**
 * Verifies every file in `filesDir` against `sumsText` and `expectedFilesSha256`.
 * Refuses missing files, extra unlisted files, tampered files, or a mismatched `files-sha256`.
 */
export function verifyOwnBuildFiles(filesDir, sumsText, expectedFilesSha256 = "", requiredNames = []) {
  const problems = [];
  if (!sumsText || !sumsText.trim()) {
    return ["SHA256SUMS is empty or missing"];
  }
  const actualDigest = computeFilesDigest(sumsText);
  if (expectedFilesSha256) {
    const want = normalizeHex(expectedFilesSha256);
    if (!HEX_64.test(want)) problems.push(`invalid expected files-sha256: ${expectedFilesSha256}`);
    else if (actualDigest !== want) {
      problems.push(`files-sha256 mismatch: SHA256SUMS digest is ${actualDigest}, expected ${want}`);
    }
  }
  const sums = parseSums(sumsText);
  if (sums.size === 0) {
    problems.push("SHA256SUMS lists no valid file entries");
    return problems;
  }
  for (const req of requiredNames) {
    if (!sums.has(req)) {
      problems.push(`missing required release file in SHA256SUMS: ${req}`);
    }
  }
  const present = existsSync(filesDir)
    ? readdirSync(filesDir).filter((f) => !IGNORED_META_FILES.has(f))
    : [];
  for (const name of present) {
    if (!sums.has(name)) {
      problems.push(`unexpected file not listed in SHA256SUMS: ${name}`);
      continue;
    }
    const got = sha256File(join(filesDir, name));
    if (got !== sums.get(name)) {
      problems.push(`tampered file ${name}: got ${got}, expected ${sums.get(name)}`);
    }
  }
  for (const name of sums.keys()) {
    if (!present.includes(name)) {
      problems.push(`missing file listed in SHA256SUMS: ${name}`);
    }
  }
  return problems;
}

/**
 * Extracts `files-sha256=<64 hex>` from a GitHub `device-round` commit status description, if present.
 */
export function extractFilesSha256FromStatuses(statuses) {
  if (!Array.isArray(statuses)) return null;
  for (const s of statuses) {
    if (s?.context === "device-round" && typeof s?.description === "string") {
      const m = /files-sha256=([0-9a-fA-F]{64})/.exec(s.description);
      if (m) return normalizeHex(m[1]);
    }
  }
  return null;
}

/**
 * Verifies a downloaded draft release directory (`SHA256SUMS`, `files-sha256`, required installers,
 * optional expected digest from `device-round` status).
 */
export function verifyDraftDir({
  tag,
  platform = "all",
  filesDir,
  expectedFilesSha256 = "",
  repo = "",
  sha = "",
  exec = execFileSync,
}) {
  const sumsPath = join(filesDir, "SHA256SUMS");
  const digestPath = join(filesDir, "files-sha256");
  if (!existsSync(sumsPath)) return { ok: false, problems: [`missing SHA256SUMS in ${filesDir}`] };
  if (!existsSync(digestPath)) return { ok: false, problems: [`missing files-sha256 in ${filesDir}`] };

  const sumsText = readFileSync(sumsPath, "utf8");
  const draftDigest = normalizeHex(readFileSync(digestPath, "utf8"));
  const requiredNames = expectedPrimaryFiles(tag, platform);
  const problems = verifyOwnBuildFiles(filesDir, sumsText, draftDigest, requiredNames);

  if (expectedFilesSha256) {
    const want = normalizeHex(expectedFilesSha256);
    if (!HEX_64.test(want)) problems.push(`invalid expected files-sha256: ${expectedFilesSha256}`);
    else if (draftDigest !== want) {
      problems.push(`draft files-sha256 (${draftDigest}) != expected (${want})`);
    }
  }

  if (repo && sha) {
    try {
      const raw = exec("gh", ["api", `repos/${repo}/commits/${sha}/statuses`], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      const pinned = extractFilesSha256FromStatuses(JSON.parse(raw));
      if (pinned && pinned !== draftDigest) {
        problems.push(`draft files-sha256 (${draftDigest}) != device-round status files-sha256 (${pinned})`);
      }
    } catch (e) {
      problems.push(`failed to read commit statuses for ${repo}@${sha}: ${e.message}`);
    }
  }

  return { ok: problems.length === 0, filesSha256: draftDigest, problems };
}

/**
 * Spec 23 §4a.3: verifies the `ks-release` keychain signing certificate SHA-256 matches the
 * installed app certificate SHA-256 (`/Applications/Karya Code.app`) before signing.
 */
export function verifyMacCertMatch({ keychainCertSha256, installedAppCertSha256 }) {
  const keyHex = normalizeHex(keychainCertSha256);
  const appHex = normalizeHex(installedAppCertSha256);
  if (!HEX_64.test(keyHex)) {
    return { ok: false, problem: "keychain certificate SHA-256 is missing or invalid" };
  }
  if (!HEX_64.test(appHex)) {
    return { ok: false, problem: "installed app certificate SHA-256 is missing or invalid" };
  }
  if (keyHex !== appHex) {
    return {
      ok: false,
      problem: `Mac signing certificate SHA-256 mismatch (keychain=${keyHex}, installed=${appHex}); refusing to sign so macOS permissions are not lost`,
    };
  }
  return { ok: true, sha256: keyHex };
}

/**
 * Extracts the leaf certificate SHA-256 from a macOS `.app` bundle via `codesign` + `openssl`.
 * Never reads or prints any private key.
 */
export function readAppCertSha256(appPath, exec = execFileSync) {
  const tmpDir = mkdtempSync(join(tmpdir(), "ks-cert-check-"));
  try {
    const prefix = join(tmpDir, "cert");
    exec("codesign", ["-d", `--extract-certificates=${prefix}`, appPath], { stdio: ["ignore", "pipe", "pipe"] });
    const leaf = `${prefix}0`;
    if (!existsSync(leaf)) throw new Error(`no signing certificate found in ${appPath}`);
    const out = exec("openssl", ["x509", "-inform", "DER", "-in", leaf, "-noout", "-fingerprint", "-sha256"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    const m = /SHA256 Fingerprint=([0-9A-Fa-f:]+)/.exec(out);
    if (!m) throw new Error(`could not parse SHA-256 fingerprint for ${appPath}`);
    return normalizeHex(m[1]);
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

/**
 * Extracts the certificate SHA-256 for `identity` inside the macOS `keychainName` keychain.
 * Reads only the public certificate (`find-certificate -p`), never private keys.
 */
export function readKeychainCertSha256(keychainName, identity, exec = execFileSync) {
  const pem = exec("security", ["find-certificate", "-c", identity, "-p", keychainName], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  if (!pem.includes("BEGIN CERTIFICATE")) {
    throw new Error(`certificate "${identity}" not found in keychain "${keychainName}"`);
  }
  const tmpDir = mkdtempSync(join(tmpdir(), "ks-kc-cert-"));
  try {
    const certFile = join(tmpDir, "cert.pem");
    writeFileSync(certFile, pem, "utf8");
    const out = exec("openssl", ["x509", "-in", certFile, "-noout", "-fingerprint", "-sha256"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    const m = /SHA256 Fingerprint=([0-9A-Fa-f:]+)/.exec(out);
    if (!m) throw new Error(`could not parse keychain certificate SHA-256 for "${identity}"`);
    return normalizeHex(m[1]);
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

/** Reads free bytes on the filesystem containing `targetPath`. */
export function defaultFreeDiskBytes(targetPath = process.cwd()) {
  const s = statfsSync(targetPath);
  return Number(s.bavail) * Number(s.bsize);
}

/** Detects whether the host computer is running on AC power (`true`) or battery (`false`). */
export function defaultIsOnAcPower(platform = process.platform, exec = execFileSync) {
  if (platform === "darwin") {
    const out = exec("pmset", ["-g", "batt"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
    if (/AC Power/i.test(out)) return true;
    if (/Battery Power/i.test(out)) return false;
    return true;
  }
  if (platform === "win32") {
    const out = exec(
      "powershell",
      ["-NoProfile", "-Command", "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SystemInformation]::PowerStatus.PowerLineStatus"],
      { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
    ).trim();
    return /^Online$/i.test(out);
  }
  return true;
}

/** Spec 23 §4.1 preflight checks: refuses dirty tree, unpushed commit, battery power, or < 20 GB free. */
export function runPreflight({
  repoDir = process.cwd(),
  commit = "HEAD",
  minFreeBytes = MIN_FREE_DISK_BYTES,
  isDirty = null,
  isPushed = null,
  isOnAcPower = null,
  freeDiskBytes = null,
  exec = execFileSync,
} = {}) {
  const problems = [];

  const dirty = isDirty !== null
    ? isDirty
    : exec("git", ["-C", repoDir, "status", "--porcelain"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim().length > 0;
  if (dirty) problems.push("working tree is dirty; commit or clean changes before building a release");

  let resolvedCommit = commit;
  if (isPushed !== null) {
    if (!isPushed) problems.push(`commit ${commit} is not pushed to origin`);
  } else {
    resolvedCommit = exec("git", ["-C", repoDir, "rev-parse", commit], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
    const remotes = exec("git", ["-C", repoDir, "branch", "-r", "--contains", resolvedCommit], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    const tags = exec("git", ["-C", repoDir, "tag", "--points-at", resolvedCommit], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    if (!remotes && !tags) {
      problems.push(`commit ${resolvedCommit} is not pushed to any remote branch`);
    }
  }

  const acPower = isOnAcPower !== null ? isOnAcPower : defaultIsOnAcPower();
  if (!acPower) problems.push("computer is on battery power; connect AC charger before building a release");

  const freeBytes = freeDiskBytes !== null ? freeDiskBytes : defaultFreeDiskBytes(repoDir);
  if (!(freeBytes >= minFreeBytes)) {
    const freeGb = (freeBytes / (1024 ** 3)).toFixed(2);
    const minGb = (minFreeBytes / (1024 ** 3)).toFixed(0);
    problems.push(`insufficient free disk space: ${freeGb} GB free (minimum ${minGb} GB)`);
  }

  return { ok: problems.length === 0, commit: resolvedCommit, freeBytes, problems };
}

/**
 * D45 isolated clean-build environment: fresh directories for Cargo target and Cargo home
 * (downloads); clears shared compiler/native cache variables.
 */
export function isolatedBuildEnv(workRoot) {
  const root = resolve(workRoot);
  return {
    sourceDir: join(root, "src"),
    targetDir: join(root, "cargo-target"),
    cargoHome: join(root, "cargo-home"),
    outDir: join(root, "out"),
    metaDir: join(root, "meta"),
    env: {
      CARGO_TARGET_DIR: join(root, "cargo-target"),
      CARGO_HOME: join(root, "cargo-home"),
      RUSTC_WRAPPER: "",
      SCCACHE_DIR: "",
      STREAMFLIX_FFMPEG_CACHE: "",
    },
  };
}

/** Extracts a clean commit copy via `git archive` (never builds from a dirty worktree). */
export function extractCleanArchive(repoDir, commit, destDir, exec = execFileSync) {
  mkdirSync(destDir, { recursive: true });
  const tarPath = join(destDir, "..", ".ks-archive.tar");
  try {
    exec("git", ["-C", repoDir, "archive", "--format=tar", "-o", tarPath, commit], { stdio: ["ignore", "pipe", "pipe"] });
    exec("tar", ["-xf", tarPath, "-C", destDir], { stdio: ["ignore", "pipe", "pipe"] });
  } finally {
    if (existsSync(tarPath)) unlinkSync(tarPath);
  }
}

/** Spec 23 §4a.2 build plan for Karya Code (own scripts, `--locked`, D45 isolated caches). */
export function buildPlan({
  version,
  commit,
  os,
  variant = "prod",
  workRoot,
  keychainName = "ks-release",
  identity = "KS Suite Mac Signing",
  refApp = "/Applications/Karya Code.app",
}) {
  if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) throw new Error(`invalid version: ${version}`);
  if (!os || !["macos", "windows"].includes(os)) throw new Error(`os must be macos or windows, got ${os}`);
  if (!["prod", "dev"].includes(variant)) throw new Error(`variant must be prod or dev, got ${variant}`);
  const iso = isolatedBuildEnv(workRoot);
  const appFeatures = variant === "dev" ? ["--features", "ks-selftest"] : [];
  const extFeatures = variant === "dev"
    ? ["--features", "ks-code-browser/dev,ks-code-computer/dev,ks-code-voice/engine"]
    : ["--features", "ks-code-voice/engine"];
  const steps = [
    { name: "git-archive", cmd: ["git", "archive", "--format=tar", commit], cwd: workRoot },
    { name: "npm-ci", cmd: ["npm", "ci"], cwd: iso.sourceDir },
    { name: "set-version", cmd: ["node", "scripts/set-version.mjs", `v${version}`], cwd: iso.sourceDir },
    { name: "cargo-build-app", cmd: ["cargo", "build", "--locked", "--release", ...appFeatures], cwd: iso.sourceDir },
    {
      name: "cargo-build-extensions",
      cmd: [
        "cargo", "build", "--locked", "--release",
        "-p", "ks-code-browser", "-p", "ks-code-computer", "-p", "ks-code-connected", "-p", "ks-code-voice",
        ...extFeatures,
      ],
      cwd: iso.sourceDir,
    },
  ];
  const prefix = variant === "dev" ? `ks-code-dev-${version}` : `ks-code-v${version}`;
  if (os === "macos") {
    const appName = variant === "dev" ? "Karya Code DEV.app" : "Karya Code.app";
    const appBundle = join(iso.targetDir, "app", appName);
    const dmgFile = join(iso.outDir, `${prefix}-macos-arm64.dmg`);
    steps.push({ name: "make-app", cmd: ["sh", "desktop/mac/make-app.sh", variant, join(iso.targetDir, "app")], cwd: iso.sourceDir });
    if (variant === "prod") {
      steps.push(
        { name: "verify-mac-cert-match", keychain: keychainName, identity, installedApp: refApp },
        { name: "sign-app", cmd: ["sh", "scripts/mac/sign-app.sh", appBundle, identity], cwd: iso.sourceDir, keychain: keychainName },
        { name: "verify-signed", cmd: ["sh", "scripts/mac/verify-signed.sh", appBundle, identity], cwd: iso.sourceDir },
        { name: "pack-extensions", cmd: ["node", "scripts/pack-archives.mjs", "prod", "macos", iso.outDir, "--sign", identity], cwd: iso.sourceDir, keychain: keychainName },
      );
    } else {
      steps.push(
        { name: "sign-app-adhoc", cmd: ["codesign", "--force", "--deep", "--sign", "-", appBundle], cwd: iso.sourceDir },
        { name: "pack-extensions", cmd: ["node", "scripts/pack-archives.mjs", "dev", "macos", iso.outDir], cwd: iso.sourceDir },
      );
    }
    steps.push({ name: "make-dmg", cmd: ["sh", "desktop/mac/make-dmg.sh", appBundle, dmgFile], cwd: iso.sourceDir });
  } else {
    const msiFile = join(iso.outDir, `${prefix}-windows-x64.msi`);
    steps.push(
      { name: "make-msi", cmd: [GIT_BASH_WIN, "desktop/windows/make-msi.sh", variant, msiFile], cwd: iso.sourceDir },
      { name: "pack-extensions", cmd: ["node", "scripts/pack-archives.mjs", variant, "windows", iso.outDir], cwd: iso.sourceDir },
    );
  }
  return { app: "karya-code", version, variant, commit, os, isolated: iso, steps };
}

/**
 * Executes a real local macOS build from a clean `git archive` with D45 isolated caches.
 * For `prod`, verifies the `ks-release` certificate SHA-256 matches `refApp` strictly after
 * compiling and before signing.
 */
function runLocalMacBuild({ repoDir, version, commit, variant, workRoot, keychainName, identity, refApp, outDir }) {
  const plan = buildPlan({ version, commit, os: "macos", variant, workRoot, keychainName, identity, refApp });
  const iso = plan.isolated;
  rmSync(workRoot, { recursive: true, force: true });
  mkdirSync(iso.outDir, { recursive: true });
  extractCleanArchive(repoDir, commit, iso.sourceDir);

  const env = { ...process.env, ...iso.env };
  const run = (cmd, args, extraEnv = {}) =>
    execFileSync(cmd, args, { cwd: iso.sourceDir, env: { ...env, ...extraEnv }, stdio: "inherit" });

  for (const step of plan.steps) {
    if (step.name === "git-archive") continue;
    if (step.name === "make-app") {
      // make-app.sh and pack-archives.mjs read target/release/* even with custom CARGO_TARGET_DIR.
      const localTarget = join(iso.sourceDir, "target");
      const linkPath = join(localTarget, "release");
      mkdirSync(localTarget, { recursive: true });
      if (!existsSync(linkPath)) symlinkSync(join(iso.targetDir, "release"), linkPath, "dir");
    }
    if (step.name === "verify-mac-cert-match") {
      const kcSha = readKeychainCertSha256(step.keychain, step.identity);
      const appSha = readAppCertSha256(step.installedApp);
      const match = verifyMacCertMatch({ keychainCertSha256: kcSha, installedAppCertSha256: appSha });
      if (!match.ok) throw new Error(match.problem);
      console.log(`macOS certificate SHA-256 verified against ${step.installedApp}: ${match.sha256}`);
      continue;
    }
    const [exe, ...args] = step.cmd;
    run(exe, args);
  }

  mkdirSync(outDir, { recursive: true });
  for (const f of readdirSync(iso.outDir)) copyFileSync(join(iso.outDir, f), join(outDir, f));
}

/**
 * Executes a real Windows build on `winHost` over SSH from a clean `git archive` with D45
 * isolated caches and the full Git Bash path (`C:\Program Files\Git\bin\bash.exe`).
 */
function runRemoteWindowsBuild({ repoDir, version, commit, variant, winHost, outDir }) {
  const tag = `karya-${variant}-${version}-${Date.now()}`;
  const remoteBase = `C:/ks-release-build/${tag}`;
  const localTmp = mkdtempSync(join(tmpdir(), "ks-win-arch-"));
  const tarPath = join(localTmp, "src.tar");
  try {
    execFileSync("git", ["-C", repoDir, "archive", "--format=tar", "-o", tarPath, commit], { stdio: "inherit" });
    execFileSync("ssh", [winHost, `powershell -NoProfile -Command "New-Item -ItemType Directory -Force -Path '${remoteBase}/src','${remoteBase}/out','${remoteBase}/cargo-target','${remoteBase}/cargo-home' | Out-Null"`], { stdio: "inherit" });
    execFileSync("scp", [tarPath, `${winHost}:${remoteBase}/src.tar`], { stdio: "inherit" });
    const appFeat = variant === "dev" ? "--features ks-selftest" : "";
    const extFeat = variant === "dev"
      ? "--features ks-code-browser/dev,ks-code-computer/dev,ks-code-voice/engine"
      : "--features ks-code-voice/engine";
    const prefix = variant === "dev" ? `ks-code-dev-${version}` : `ks-code-v${version}`;
    const shCmd = [
      "set -euo pipefail",
      `cd "${remoteBase}"`,
      `tar -xf src.tar -C src`,
      `cd src`,
      `export PATH="$HOME/.cargo/bin:$PATH"`,
      `export WIX="\${WIX:-C:\\Program Files (x86)\\WiX Toolset v3.14\\}"`,
      `export CARGO_TARGET_DIR="${remoteBase}/cargo-target"`,
      `export CARGO_HOME="${remoteBase}/cargo-home"`,
      `export RUSTC_WRAPPER="" SCCACHE_DIR="" STREAMFLIX_FFMPEG_CACHE=""`,
      `npm ci`,
      `node scripts/set-version.mjs "v${version}"`,
      `cargo build --locked --release ${appFeat}`,
      `cargo build --locked --release -p ks-code-browser -p ks-code-computer -p ks-code-connected -p ks-code-voice ${extFeat}`,
      `mkdir -p target`,
      `[ -e target/release ] || cmd //c "mklink /J target\\\\release $(cygpath -w "${remoteBase}/cargo-target/release")"`,
      `sh desktop/windows/make-msi.sh "${variant}" "${remoteBase}/out/${prefix}-windows-x64.msi"`,
      `node scripts/pack-archives.mjs "${variant}" windows "${remoteBase}/out"`,
    ].join(" && ");
    const bashArg = shCmd.replaceAll('"', '\\"');
    execFileSync("ssh", [winHost, `"${GIT_BASH_WIN}" -lc "${bashArg}"`], { stdio: "inherit" });
    mkdirSync(outDir, { recursive: true });
    execFileSync("scp", [`${winHost}:${remoteBase}/out/*`, `${outDir}/`], { stdio: "inherit" });
  } finally {
    rmSync(localTmp, { recursive: true, force: true });
  }
}

/**
 * Uploads files + SHA256SUMS + files-sha256 to a GitHub DRAFT release.
 * Refuses to overwrite an already-published release.
 */
export function uploadDraftRelease({ repo, tag, title, notesFile, filesDir, metaDir, exec = execFileSync }) {
  try {
    const isDraft = exec("gh", ["release", "view", tag, "--repo", repo, "--json", "isDraft", "--jq", ".isDraft"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    if (isDraft === "false") {
      throw new Error(`${tag} is already published on ${repo}; refusing to modify it`);
    }
    if (isDraft === "true") {
      exec("gh", ["release", "delete", tag, "--repo", repo, "--yes"], { stdio: ["ignore", "pipe", "pipe"] });
    }
  } catch (e) {
    if (/already published/.test(e.message)) throw e;
  }
  const assets = readdirSync(filesDir)
    .filter((f) => !IGNORED_META_FILES.has(f))
    .map((f) => join(filesDir, f));
  assets.push(join(metaDir, "SHA256SUMS"), join(metaDir, "files-sha256"));
  exec(
    "gh",
    ["release", "create", tag, "--repo", repo, "--draft", "--verify-tag", "--title", title, "--notes-file", notesFile, ...assets],
    { stdio: ["ignore", "pipe", "pipe"] },
  );
  return { repo, tag, draft: true, assetCount: assets.length };
}

/**
 * Verifies every entry in a GitHub Actions run's `referenced_workflows` resolves to the exact
 * same commit SHA (and matches `expectedSha` when given).
 */
export function checkReferencedWorkflows(runData, expectedSha = null) {
  const refs = runData?.referenced_workflows;
  const problems = [];
  if (!Array.isArray(refs) || refs.length === 0) {
    return { ok: false, sha: null, problems: ["referenced_workflows is empty or missing"] };
  }
  const want = expectedSha ? expectedSha.trim().toLowerCase() : null;
  if (want && !HEX_40.test(want)) {
    return { ok: false, sha: null, problems: [`invalid expected commit SHA: ${expectedSha}`] };
  }
  const seen = new Map();
  for (const entry of refs) {
    const path = entry?.path ?? "(unknown workflow)";
    const sha = (entry?.sha ?? "").trim().toLowerCase();
    if (!HEX_40.test(sha)) {
      problems.push(`${path}: missing or invalid commit SHA (${entry?.sha ?? "none"})`);
      continue;
    }
    if (!seen.has(sha)) seen.set(sha, []);
    seen.get(sha).push(path);
  }
  const shas = [...seen.keys()];
  if (shas.length > 1) {
    const detail = shas.map((s) => `${s}: [${seen.get(s).join(", ")}]`).join("; ");
    problems.push(`referenced_workflows resolved to multiple commit SHAs: ${detail}`);
  }
  if (want && shas.length > 0 && (shas.length !== 1 || shas[0] !== want)) {
    problems.push(`referenced_workflows SHA mismatch: expected ${want}, got ${shas.join(", ")}`);
  }
  return {
    ok: problems.length === 0,
    sha: shas.length === 1 ? shas[0] : null,
    count: refs.length,
    problems,
  };
}

/**
 * Spec 23 §4a.4 `--dry-run` self-check: proves valid files + SHA256SUMS pass, tampered file is
 * refused, missing file is refused, extra unlisted file is refused, wrong files-sha256 is refused,
 * Mac cert mismatch is refused, and referenced_workflows mismatch is refused.
 */
export function runDryRunSelfCheck() {
  const dir = mkdtempSync(join(tmpdir(), "ks-release-build-dry-run-"));
  const checks = [];
  try {
    const filesDir = join(dir, "files");
    const metaDir = join(dir, "meta");
    mkdirSync(filesDir, { recursive: true });
    writeFileSync(join(filesDir, "ks-code-v1.6.0-macos-arm64.dmg"), "sample-dmg-bytes-v1.6.0");
    writeFileSync(join(filesDir, "ks-code-v1.6.0-windows-x64.msi"), "sample-msi-bytes-v1.6.0");

    const { sumsText, filesSha256 } = writeChecksums(filesDir, metaDir);
    const req = expectedPrimaryFiles("v1.6.0", "all");

    const valid = verifyOwnBuildFiles(filesDir, sumsText, filesSha256, req);
    checks.push({ name: "valid-files-pass", ok: valid.length === 0, problems: valid });

    writeFileSync(join(filesDir, "ks-code-v1.6.0-windows-x64.msi"), "TAMPERED-msi-bytes");
    const tampered = verifyOwnBuildFiles(filesDir, sumsText, filesSha256, req);
    checks.push({ name: "tampered-file-refused", ok: tampered.some((p) => /tampered file/.test(p)), problems: tampered });
    writeFileSync(join(filesDir, "ks-code-v1.6.0-windows-x64.msi"), "sample-msi-bytes-v1.6.0");

    unlinkSync(join(filesDir, "ks-code-v1.6.0-macos-arm64.dmg"));
    const missing = verifyOwnBuildFiles(filesDir, sumsText, filesSha256, req);
    checks.push({ name: "missing-file-refused", ok: missing.some((p) => /missing file/.test(p)), problems: missing });
    writeFileSync(join(filesDir, "ks-code-v1.6.0-macos-arm64.dmg"), "sample-dmg-bytes-v1.6.0");

    writeFileSync(join(filesDir, "unexpected.bin"), "extra");
    const extra = verifyOwnBuildFiles(filesDir, sumsText, filesSha256, req);
    checks.push({ name: "extra-file-refused", ok: extra.some((p) => /unexpected file/.test(p)), problems: extra });
    unlinkSync(join(filesDir, "unexpected.bin"));

    const badDigest = verifyOwnBuildFiles(filesDir, sumsText, "0".repeat(64), req);
    checks.push({ name: "wrong-files-sha256-refused", ok: badDigest.some((p) => /files-sha256 mismatch/.test(p)), problems: badDigest });

    const certBad = verifyMacCertMatch({ keychainCertSha256: "1".repeat(64), installedAppCertSha256: "2".repeat(64) });
    const certGood = verifyMacCertMatch({ keychainCertSha256: "a".repeat(64), installedAppCertSha256: "A".repeat(64) });
    checks.push({ name: "mac-cert-mismatch-refused", ok: !certBad.ok && certGood.ok, problems: certBad.ok ? ["mismatch accepted"] : [] });

    const shaA = "a".repeat(40);
    const shaB = "b".repeat(40);
    const wfOk = checkReferencedWorkflows({
      referenced_workflows: [
        { path: "kslabs-apps/ks-core/.github/workflows/tauri-app-release-check.yml@release", sha: shaA },
        { path: "kslabs-apps/ks-core/.github/workflows/tauri-app-release-publish.yml@release", sha: shaA },
        { path: "kslabs-apps/ks-core/.github/workflows/release-proofs.yml@release", sha: shaA },
      ],
    }, shaA);
    const wfBad = checkReferencedWorkflows({
      referenced_workflows: [
        { path: "kslabs-apps/ks-core/.github/workflows/tauri-app-release-check.yml@release", sha: shaA },
        { path: "kslabs-apps/ks-core/.github/workflows/release-proofs.yml@release", sha: shaB },
      ],
    });
    checks.push({
      name: "referenced-workflows-check",
      ok: wfOk.ok && !wfBad.ok && wfBad.problems.some((p) => /multiple commit SHAs/.test(p)),
      problems: [...wfOk.problems, ...(!wfBad.ok ? [] : ["mismatch accepted"])],
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  return { ok: checks.every((c) => c.ok), checks };
}

function parseFlags(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (!arg.startsWith("--")) continue;
    const key = arg.slice(2);
    if (i + 1 < argv.length && !argv[i + 1].startsWith("--")) out[key] = argv[++i];
    else out[key] = true;
  }
  return out;
}

async function main(argv) {
  const [cmd, ...rest] = argv;
  const o = parseFlags(rest);
  if (cmd === "dry-run" || o["dry-run"]) {
    const res = runDryRunSelfCheck();
    for (const c of res.checks) console.log(`${c.ok ? "PASS" : "FAIL"}  ${c.name}`);
    console.log(`release-build dry-run: ${res.ok ? "OK" : "FAILED"}.`);
    return res.ok ? 0 : 1;
  }
  if (cmd === "preflight") {
    const res = runPreflight({ repoDir: o.repo || process.cwd(), commit: o.commit || "HEAD" });
    for (const p of res.problems) console.error(`ERROR: ${p}`);
    if (res.ok) console.log(`release-build preflight: OK (commit=${res.commit})`);
    return res.ok ? 0 : 1;
  }
  if (cmd === "build") {
    const repoDir = o.repo || process.cwd();
    const version = o.version;
    const commit = o.commit || "HEAD";
    const platform = o.platform || "all";
    const variant = o.variant || "prod";
    if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
      console.error("usage: release-build.mjs build --version <X.Y.Z> --commit <sha> --platform macos|windows|all --variant prod|dev");
      return 2;
    }
    const pf = runPreflight({ repoDir, commit });
    if (!pf.ok) {
      for (const p of pf.problems) console.error(`ERROR: ${p}`);
      return 1;
    }
    const workRoot = o.work || join(tmpdir(), `karya-release-${version}-${variant}`);
    const outDir = join(workRoot, "dist");
    const metaDir = join(workRoot, "meta");
    if (platform === "macos" || platform === "all") {
      runLocalMacBuild({
        repoDir,
        version,
        commit: pf.commit,
        variant,
        workRoot: join(workRoot, "mac"),
        keychainName: o.keychain || "ks-release",
        identity: o.identity || "KS Suite Mac Signing",
        refApp: o["ref-app"] || "/Applications/Karya Code.app",
        outDir,
      });
    }
    if (platform === "windows" || platform === "all") {
      runRemoteWindowsBuild({
        repoDir,
        version,
        commit: pf.commit,
        variant,
        winHost: o["win-host"] || "win-test",
        outDir,
      });
    }
    const sums = writeChecksums(outDir, metaDir);
    console.log(`release-build complete: out=${outDir} files-sha256=${sums.filesSha256}`);
    return 0;
  }
  if (cmd === "checksums") {
    if (!o.files || !o.meta) {
      console.error("usage: release-build.mjs checksums --files <dir> --meta <dir>");
      return 2;
    }
    const res = writeChecksums(o.files, o.meta);
    console.log(`files-sha256=${res.filesSha256}`);
    return 0;
  }
  if (cmd === "verify-draft") {
    if (!o.tag || !o.files) {
      console.error("usage: release-build.mjs verify-draft --tag <tag> --platform <mac|windows|all> --files <dir> [--repo <owner/repo>] [--sha <sha>]");
      return 2;
    }
    const res = verifyDraftDir({
      tag: o.tag,
      platform: o.platform || "all",
      filesDir: o.files,
      expectedFilesSha256: o["expected-files-sha256"] || "",
      repo: o.repo || "",
      sha: o.sha || "",
    });
    for (const p of res.problems) console.error(`ERROR: ${p}`);
    if (res.ok) console.log(`release-build verify-draft: OK (files-sha256=${res.filesSha256})`);
    return res.ok ? 0 : 1;
  }
  if (cmd === "upload-draft") {
    for (const req of ["repo", "tag", "title", "notes", "files", "meta"]) {
      if (!o[req]) {
        console.error(`missing --${req}`);
        return 2;
      }
    }
    const res = uploadDraftRelease({
      repo: o.repo,
      tag: o.tag,
      title: o.title,
      notesFile: o.notes,
      filesDir: o.files,
      metaDir: o.meta,
    });
    console.log(`release-build upload-draft: OK (${res.repo} ${res.tag}, ${res.assetCount} assets)`);
    return 0;
  }
  if (cmd === "verify-cert") {
    const res = verifyMacCertMatch({
      keychainCertSha256: o["keychain-sha256"],
      installedAppCertSha256: o["app-sha256"] || (o.app ? readAppCertSha256(o.app) : ""),
    });
    if (!res.ok) {
      console.error(`ERROR: ${res.problem}`);
      return 1;
    }
    console.log(`release-build verify-cert: OK (${res.sha256})`);
    return 0;
  }
  if (cmd === "check-workflows") {
    if (!o.run) {
      console.error("usage: release-build.mjs check-workflows --run <run.json> [--expected-sha <sha>]");
      return 2;
    }
    const runData = JSON.parse(readFileSync(o.run, "utf8"));
    const res = checkReferencedWorkflows(runData, o["expected-sha"] || null);
    for (const p of res.problems) console.error(`ERROR: ${p}`);
    if (res.ok) console.log(`release-build check-workflows: OK (${res.count} workflows at ${res.sha})`);
    return res.ok ? 0 : 1;
  }
  if (cmd === "plan") {
    const plan = buildPlan({
      version: o.version,
      commit: o.commit || "HEAD",
      os: o.os,
      variant: o.variant || "prod",
      workRoot: o.work || join(tmpdir(), "ks-release-build"),
    });
    console.log(JSON.stringify(plan, null, 2));
    return 0;
  }
  console.error("usage: release-build.mjs <preflight|build|checksums|verify-draft|upload-draft|verify-cert|check-workflows|plan|dry-run>");
  return 2;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exit(await main(process.argv.slice(2)));
}
