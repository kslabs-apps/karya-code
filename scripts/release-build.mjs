#!/usr/bin/env node
// Local release builder for Karya Code on the owner's own Mac and Windows PC
// (Spec 23 §4 pts 1-3, 6 & §4a). Pure Node standard library + ks-core's parseSums.
//
//   node scripts/release-build.mjs preflight [--repo <dir>] [--commit <sha>] [--win-host win-test]
//   node scripts/release-build.mjs build --version <X.Y.Z> --commit <sha> --platform macos|windows|all --variant prod|dev [--work <dir>] [--win-host win-test] [--keychain ks-release] [--ref-app "/Applications/Karya Code.app"] [--repo owner/repo] [--cargo-home <dir>] [--win-cargo-home <dir>] [--win-target-cache <dir>] [--no-target-cache] [--combined-cargo-build]
//   node scripts/release-build.mjs warm-cache --platform windows --variant prod|dev [--commit <sha>] [--win-host win-test] [--win-cargo-home <dir>] [--win-target-cache <dir>] [--repo-dir <dir>] [--combined-cargo-build]
//   node scripts/release-build.mjs target-cache-key --variant prod|dev --features <list> --lock <Cargo.lock> --cargo-toml <Cargo.toml> [--config <.cargo/config.toml>]
//   node scripts/release-build.mjs prune-target-cache --cache-root <dir> --variant prod|dev [--keep 2] [--active <name>]
//   node scripts/release-build.mjs record-device-round --repo <owner/repo> --commit <sha> --results <mac=pass,windows=pass> [--tree <40hex>] [--url <url>] [--repo-dir <dir>] [--dry-run]
//   node scripts/release-build.mjs check-pre-tag --repo <owner/repo> --commit <sha> --platforms <mac,windows> [--repo-dir <dir>]
//   node scripts/release-build.mjs checksums --files <dir> --meta <dir>
//   node scripts/release-build.mjs record-status --repo <owner/repo> --commit <sha> --files <dir> --meta <dir> [--repo-dir <dir>]
//   node scripts/release-build.mjs verify-draft --tag <tag> --platform mac|windows|all --files <dir> [--variant prod|dev] [--repo <owner/repo>] [--sha <sha>] [--repo-dir <dir>] [--expected-files-sha256 <hex>]
//   node scripts/release-build.mjs upload-draft --repo <owner/repo> --tag <tag> --title <title> --notes <file> --files <dir> --meta <dir> [--target <sha>]
//   node scripts/release-build.mjs verify-cargo-cache --cargo-home <dir> --lock <Cargo.lock> [--prune-stale]
//   node scripts/release-build.mjs verify-cert --keychain-sha256 <hex> (--app-sha256 <hex> | --app <path>)
//   node scripts/release-build.mjs check-workflows --run <run.json> [--expected-sha <sha>]
//   node scripts/release-build.mjs plan --version <X.Y.Z> --commit <sha> --os macos|windows [--variant prod|dev] [--work <dir>]
//   node scripts/release-build.mjs dry-run
//
// Never prints signing secrets, private keys, or keychain passwords.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  statfsSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  ALLOWED_PLATFORMS as PROOF_ALLOWED_PLATFORMS,
  extractTreeSha,
  hasExactPlatformPass,
} from "../node_modules/ks-utility/typescript/tools/check-release-proofs.mjs";
import { parseSums } from "../node_modules/ks-utility/typescript/tools/release-verify.mjs";

export const MIN_FREE_DISK_BYTES = 20 * 1024 * 1024 * 1024; // 20 GB
export const MIN_BATTERY_PERCENT = 50;
export const REMOTE_BUILD_ROOT = "C:/ks-release-build";
export const DEFAULT_MAC_CARGO_HOME = join(homedir(), "Library/Caches/ks-release-cargo-home");
export const DEFAULT_WIN_CARGO_HOME = "C:/ks-release-cargo-home";
export const DEFAULT_WIN_TARGET_CACHE_ROOT = "C:/ks-release-target-cache";
export const TARGET_CACHE_MARKER = ".ks-release-cache-v1";
/** In the Windows release Cargo home: SHA-256 of the `Cargo.lock` whose crates were last uploaded and verified there. */
export const CARGO_CACHE_LOCK_MARKER = ".ks-cargo-cache-lock-v1";
/** Built by the second `cargo build`, in a target folder of its own beside the app's. */
export const WINDOWS_EXTENSION_PROGRAMS = Object.freeze([
  "karya-browser.exe",
  "karya-computer.exe",
  "karya-connected.exe",
  "karya-codesweep.exe",
  "karya-voice.exe",
]);
export const TARGET_CACHE_KEEP = 2;
export const RELEASE_FILES_CONTEXT = "release-files";
export const DEVICE_ROUND_CONTEXT = "device-round";
export const WORKSPACE_CRATES = Object.freeze([
  "ks-code",
  "ks-code-core",
  "ks-code-cli",
  "ks-code-logs",
  "ks-code-browser",
  "ks-code-computer",
  "ks-code-connected",
  "ks-code-connected-wire",
  "ks-code-voice",
  "ks-code-voice-wire",
  "ks-code-codesweep",
]);
export const RELEASE_BUILD_PACKAGES = Object.freeze([
  "ks-code",
  "ks-code-cli",
  "ks-code-logs",
  "ks-code-browser",
  "ks-code-computer",
  "ks-code-connected",
  "ks-code-codesweep",
  "ks-code-voice",
]);

/** Feature list string for the combined release build (prod and dev never share features or cache). */
export function cargoBuildFeatures(variant = "prod") {
  if (!["prod", "dev"].includes(variant)) throw new Error(`variant must be prod or dev, got ${variant}`);
  return variant === "dev"
    ? "ks-code/ks-selftest,ks-code-browser/dev,ks-code-computer/dev,ks-code-voice/engine"
    : "ks-code-voice/engine";
}

/** Combined `cargo build` arguments for app, CLI, logs, and all 5 extensions. */
export function cargoBuildAllArgs(variant = "prod") {
  return [
    "build",
    "--locked",
    "--release",
    ...RELEASE_BUILD_PACKAGES.flatMap((pkg) => ["-p", pkg]),
    "--features",
    cargoBuildFeatures(variant),
  ];
}

/** Extracts `[profile.release]` and `[profile.release.*]` sections deterministically from Cargo.toml. */
export function extractReleaseProfiles(cargoTomlText) {
  const lines = String(cargoTomlText || "").replace(/\r\n/g, "\n").split("\n");
  const sections = [];
  let inRelease = false;
  let current = [];
  for (const line of lines) {
    const trimmed = line.trim();
    if (/^\[/.test(trimmed)) {
      if (inRelease && current.length > 0) sections.push(current.join("\n").trim());
      inRelease = /^\[profile\.release(?:\.[^\]]+)?\]$/.test(trimmed);
      current = inRelease ? [trimmed] : [];
      continue;
    }
    if (inRelease && trimmed && !trimmed.startsWith("#")) current.push(trimmed);
  }
  if (inRelease && current.length > 0) sections.push(current.join("\n").trim());
  return sections.join("\n\n");
}

/**
 * Spec 43 §2 step 2: deterministic cache directory key for reusable third-party `cargo-target`.
 * `prod` and `dev` NEVER share a folder (variant is in both the name and hash input).
 */
export function computeTargetCacheKey({
  cargoLock = "",
  rustcVersion = "",
  cargoConfig = "",
  cargoToml = "",
  features = "",
  variant = "prod",
}) {
  if (!["prod", "dev"].includes(variant)) throw new Error(`variant must be prod or dev, got ${variant}`);
  const profileText = extractReleaseProfiles(cargoToml);
  const payload = [
    "schema=v1",
    `variant=${variant}`,
    `features=${String(features).trim()}`,
    `rustc=${String(rustcVersion).replace(/\r\n/g, "\n").trim()}`,
    `config=${String(cargoConfig).replace(/\r\n/g, "\n").trim()}`,
    `profile=${profileText}`,
    `lock=${String(cargoLock).replace(/\r\n/g, "\n")}`,
  ].join("\n---\n");
  const hash16 = sha256Bytes(Buffer.from(payload, "utf8")).slice(0, 16);
  return `v1-${variant}-${hash16}`;
}

/** Writes or refreshes the script-ownership marker inside a target cache directory. */
export function writeTargetCacheMarker(cacheDir, { key, variant, now = new Date().toISOString() }) {
  mkdirSync(cacheDir, { recursive: true });
  const markerPath = join(cacheDir, TARGET_CACHE_MARKER);
  let createdAt = now;
  if (existsSync(markerPath)) {
    try {
      const existing = JSON.parse(readFileSync(markerPath, "utf8"));
      if (typeof existing?.createdAt === "string") createdAt = existing.createdAt;
    } catch {
      // Rewrite corrupt marker cleanly.
    }
  }
  writeFileSync(
    markerPath,
    `${JSON.stringify({ version: 1, key, variant, createdAt, lastUsedAt: now }, null, 2)}\n`,
    "utf8",
  );
}

/**
 * Keeps the `keep` newest script-managed target cache directories for `variant`, removing only
 * older directories that carry `.ks-release-cache-v1` and match `^v1-<variant>-[0-9a-f]{16}$`.
 * Never touches `activeName`, foreign directories, or the other variant.
 */
export function pruneTargetCacheDirs(cacheRoot, variant, { keep = TARGET_CACHE_KEEP, activeName = "" } = {}) {
  if (!["prod", "dev"].includes(variant)) throw new Error(`variant must be prod or dev, got ${variant}`);
  if (!existsSync(cacheRoot)) return { kept: [], pruned: [] };
  const pattern = new RegExp(`^v1-${variant}-[0-9a-f]{16}$`);
  const managed = [];
  for (const entry of readdirSync(cacheRoot, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    if (!pattern.test(entry.name)) continue;
    const fullDir = join(cacheRoot, entry.name);
    const markerPath = join(fullDir, TARGET_CACHE_MARKER);
    if (!existsSync(markerPath)) continue;
    let stamp = 0;
    try {
      const data = JSON.parse(readFileSync(markerPath, "utf8"));
      const parsed = Date.parse(data?.lastUsedAt || data?.createdAt || "");
      stamp = Number.isFinite(parsed) ? parsed : 0;
    } catch {
      stamp = 0;
    }
    if (stamp === 0) {
      try { stamp = statSync(markerPath).mtimeMs; } catch { stamp = 0; }
    }
    managed.push({ name: entry.name, fullDir, stamp });
  }
  managed.sort((a, b) => (b.stamp - a.stamp) || (a.name < b.name ? 1 : -1));
  const kept = [];
  const pruned = [];
  for (const item of managed) {
    if (item.name === activeName || kept.length < keep) {
      kept.push(item.name);
      continue;
    }
    rmSync(item.fullDir, { recursive: true, force: true });
    pruned.push(item.name);
  }
  return { kept, pruned };
}

/**
 * Formats a `device-round` status description (`tree=<40hex> mac=pass windows=pass`) verified
 * against `check-release-proofs.mjs`'s exact `extractTreeSha` / `hasExactPlatformPass` parsers.
 */
export function formatDeviceRoundDescription(treeSha, results) {
  const tree = normalizeHex(treeSha);
  if (!HEX_40.test(tree)) throw new Error(`invalid 40-char tree SHA: ${treeSha}`);
  const allowed = new Set(PROOF_ALLOWED_PLATFORMS);
  const allowedStatuses = new Set(["pass", "fail", "skip"]);
  const entries = new Map();
  for (const raw of results || []) {
    const item = typeof raw === "string"
      ? (() => {
        const parts = raw.trim().split("=");
        if (parts.length !== 2) throw new Error(`invalid result token "${raw}" (expected platform=pass|fail|skip)`);
        return { platform: parts[0], status: parts[1] };
      })()
      : raw;
    if (!item || !allowed.has(item.platform)) {
      throw new Error(`unknown platform "${item?.platform}" (allowed: ${PROOF_ALLOWED_PLATFORMS.join(", ")})`);
    }
    if (!allowedStatuses.has(item.status)) {
      throw new Error(`invalid status "${item.status}" for ${item.platform} (allowed: pass, fail, skip)`);
    }
    entries.set(item.platform, item.status);
  }
  if (entries.size === 0) throw new Error("at least one platform result is required");
  const tokens = [...entries.entries()].map(([p, s]) => `${p}=${s}`);
  const description = `tree=${tree} ${tokens.join(" ")}`;
  if (description.length > 140) throw new Error(`device-round description exceeds 140 characters (${description.length})`);
  if (extractTreeSha(description) !== tree) throw new Error(`device-round description failed tree verification: ${description}`);
  for (const [p, s] of entries.entries()) {
    if (s === "pass" && !hasExactPlatformPass(description, p)) {
      throw new Error(`device-round description failed exact ${p}=pass verification: ${description}`);
    }
  }
  return { description, anyFail: [...entries.values()].includes("fail") };
}

/** Posts a `device-round` commit status in the exact format `check-release-proofs.mjs` expects. */
export function recordDeviceRoundStatus({
  repo,
  commit,
  treeSha = "",
  results,
  targetUrl = "",
  dryRun = false,
  repoDir = process.cwd(),
  exec = execFileSync,
}) {
  if (!/^[^/\s]+\/[^/\s]+$/.test(repo || "")) throw new Error(`invalid repo: ${repo}`);
  const dirty = exec("git", ["-C", repoDir, "status", "--porcelain"], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();
  if (dirty.length > 0) throw new Error("refusing to record device-round: working tree is dirty");
  const fullCommit = exec("git", ["-C", repoDir, "rev-parse", commit], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim().toLowerCase();
  const fullTree = treeSha
    ? normalizeHex(treeSha)
    : exec("git", ["-C", repoDir, "rev-parse", `${fullCommit}^{tree}`], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      }).trim().toLowerCase();
  const { description, anyFail } = formatDeviceRoundDescription(fullTree, results);
  const state = anyFail ? "failure" : "success";
  if (!dryRun) {
    const args = [
      "api",
      "--method", "POST",
      `repos/${repo}/statuses/${fullCommit}`,
      "-f", `state=${state}`,
      "-f", `context=${DEVICE_ROUND_CONTEXT}`,
      "-f", `description=${description}`,
    ];
    if (targetUrl) args.push("-f", `target_url=${targetUrl}`);
    exec("gh", args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  }
  return { repo, commit: fullCommit, tree: fullTree, state, context: DEVICE_ROUND_CONTEXT, description, dryRun };
}

/**
 * Pre-tag check helper: verifies `device-round` commit status on `commit` (or same-tree parents)
 * carries the exact 40-char `tree=<40hex>` and `<platform>=pass` token for every required platform.
 */
export function checkPreTagDeviceRound({
  repo,
  commit,
  platforms,
  repoDir = process.cwd(),
  exec = execFileSync,
}) {
  if (!Array.isArray(platforms) || platforms.length === 0) {
    return { ok: false, reason: "platforms list is required" };
  }
  const { targetSha, targetTree, candidateShas } = findSameTreeCommits(commit, repoDir, exec);
  for (const sha of candidateShas) {
    const raw = exec("gh", ["api", `repos/${repo}/commits/${sha}/statuses?per_page=50`], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    const list = JSON.parse(raw);
    const latest = Array.isArray(list) ? list.find((s) => s && s.context === DEVICE_ROUND_CONTEXT) : null;
    if (!latest) continue;
    if (latest.state !== "success") {
      return { ok: false, reason: `${DEVICE_ROUND_CONTEXT} state is "${latest.state}" on ${sha}` };
    }
    const foundTree = extractTreeSha(latest.description);
    if (foundTree !== targetTree) {
      return { ok: false, reason: `${DEVICE_ROUND_CONTEXT} tree (${foundTree ?? "missing"}) != ${targetTree}` };
    }
    const missing = platforms.filter((p) => !hasExactPlatformPass(latest.description, p));
    if (missing.length > 0) {
      return { ok: false, reason: `missing exact token(s) ${missing.map((p) => `${p}=pass`).join(", ")} on ${sha}` };
    }
    return { ok: true, sha, tree: foundTree, description: latest.description };
  }
  return { ok: false, reason: `no ${DEVICE_ROUND_CONTEXT} commit status found for ${targetSha} (tree ${targetTree})` };
}

/** Spec 43 §3: emits one privacy-safe JSON metrics line per build/warm run (no host/user paths). */
export function formatReleaseMetrics({
  version,
  variant,
  platform,
  commit,
  targetCache = null,
  steps = {},
  sizes = {},
  stops = [],
  totalSeconds = 0,
}) {
  return JSON.stringify({
    schema: 1,
    app: "karya-code",
    version: version || "0.0.0",
    variant,
    platform,
    commit: normalizeHex(commit).slice(0, 12),
    targetCache: targetCache ?? { enabled: false, mode: "from-zero" },
    steps,
    sizes,
    stops,
    totalSeconds: Number(totalSeconds),
  });
}
const RELEASE_BUILD_VERIFY_TOOL = "node_modules/ks-utility/typescript/tools/release-verify.mjs";

/**
 * Copies `node_modules/ks-utility/typescript` outside `node_modules` so Node v26 can run
 * `release-verify.mjs` subcommands (`previous`, `updater`, `baseline`) that import `../src/appUpdate.ts`.
 */
export function withReleaseVerifyTool(repoDir, fn) {
  const srcDir = join(repoDir, "node_modules", "ks-utility", "typescript");
  const tmpDir = mkdtempSync(join(tmpdir(), "ks-rv-"));
  try {
    const destDir = join(tmpDir, "typescript");
    cpSync(srcDir, destDir, { recursive: true });
    return fn(join(destDir, "tools", "release-verify.mjs"));
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}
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

/** SHA-256 of the canonical SHA256SUMS text (pinned in `release-files` status and `publish-own`). */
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
export function expectedPrimaryFiles(tag, platform = "all", variant = "prod") {
  const m = /^(?:(mac|windows)-)?v(\d+\.\d+\.\d+)$/.exec(tag ?? "");
  if (!m) throw new Error(`invalid release tag: ${tag}`);
  const ver = m[2];
  const plat = m[1] ?? platform;
  const prefix = variant === "dev" ? `ks-code-dev-${ver}` : `ks-code-v${ver}`;
  const out = [];
  if (plat !== "windows") out.push(`${prefix}-macos-arm64.dmg`);
  if (plat !== "mac" && plat !== "macos") out.push(`${prefix}-windows-x64.msi`);
  return out;
}

/** Refuses any directory that already exists and contains files (Point 5). */
export function assertEmptyOrNewDir(dirPath) {
  if (!existsSync(dirPath)) return;
  const entries = readdirSync(dirPath);
  if (entries.length > 0) {
    throw new Error(`refusing to use non-empty output directory ${dirPath} (found ${entries.length} item(s): ${entries.slice(0, 5).join(", ")})`);
  }
}

/** Computes commit-scoped build/output paths (Point 5). */
export function defaultBuildPaths(version, variant, commit, baseDir = tmpdir(), customWorkRoot = null) {
  const shortSha = normalizeHex(commit).slice(0, 12);
  if (!/^[0-9a-f]{7,12}$/.test(shortSha)) {
    throw new Error(`invalid commit SHA for build path: ${commit}`);
  }
  const workRoot = customWorkRoot ? resolve(customWorkRoot) : join(baseDir, `karya-release-${version}-${variant}-${shortSha}`);
  return {
    shortSha,
    workRoot,
    outDir: join(workRoot, `dist-${shortSha}`),
    metaDir: join(workRoot, `meta-${shortSha}`),
  };
}

/** Verifies every file in `filesDir` against `sumsText` and `expectedFilesSha256`. */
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

/** Formats the `release-files` commit status description (123 chars, fits GitHub's 140-char limit). */
export function formatReleaseFilesDescription(treeSha, filesSha256) {
  const tree = normalizeHex(treeSha);
  const files = normalizeHex(filesSha256);
  if (!HEX_40.test(tree)) throw new Error(`invalid tree SHA: ${treeSha}`);
  if (!HEX_64.test(files)) throw new Error(`invalid files-sha256: ${filesSha256}`);
  const desc = `tree=${tree} files-sha256=${files}`;
  if (desc.length > 140) throw new Error(`status description exceeds 140 characters (${desc.length})`);
  return desc;
}

/** Strictly parses `tree=<40hex> files-sha256=<64hex>` from a `release-files` status description. */
export function parseReleaseFilesDescription(description) {
  const tokens = String(description || "").trim().split(/\s+/).filter(Boolean);
  const treeMatches = tokens.filter((t) => t.startsWith("tree="));
  const fileMatches = tokens.filter((t) => t.startsWith("files-sha256="));
  if (treeMatches.length !== 1 || fileMatches.length !== 1) return null;
  const tree = treeMatches[0].slice("tree=".length).toLowerCase();
  const filesSha256 = fileMatches[0].slice("files-sha256=".length).toLowerCase();
  if (!HEX_40.test(tree) || !HEX_64.test(filesSha256)) return null;
  return { tree, filesSha256 };
}

/**
 * Walks `targetSha` and its parents that share the exact same git tree (max 50 commits),
 * so a merge commit with the same tree finds the `release-files` status posted on the FINAL commit.
 */
export function findSameTreeCommits(targetSha, repoDir = process.cwd(), exec = execFileSync) {
  const start = exec("git", ["-C", repoDir, "rev-parse", targetSha], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim().toLowerCase();
  const targetTree = exec("git", ["-C", repoDir, "rev-parse", `${start}^{tree}`], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim().toLowerCase();

  const seen = new Set([start]);
  const queue = [start];
  const candidateShas = [start];
  while (queue.length > 0 && candidateShas.length < 50) {
    const cur = queue.shift();
    const line = exec("git", ["-C", repoDir, "rev-list", "--parents", "-n", "1", cur], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    const parts = line.split(/\s+/).filter(Boolean);
    for (const parent of parts.slice(1)) {
      const p = parent.toLowerCase();
      if (seen.has(p)) continue;
      seen.add(p);
      const pTree = exec("git", ["-C", repoDir, "rev-parse", `${p}^{tree}`], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      }).trim().toLowerCase();
      if (pTree === targetTree) {
        candidateShas.push(p);
        queue.push(p);
      }
    }
  }
  return { targetSha: start, targetTree, candidateShas };
}

/**
 * Mandatory check for the `release-files` commit status on `targetSha` or a same-tree parent.
 * Missing status always fails (Point 4).
 */
export function evaluateReleaseFilesStatus({
  statusesBySha,
  candidateShas,
  targetSha,
  targetTree,
  expectedFilesSha256,
}) {
  const wantTree = normalizeHex(targetTree);
  const wantFiles = normalizeHex(expectedFilesSha256);
  if (!HEX_40.test(wantTree)) return { ok: false, reason: `invalid target tree SHA: ${targetTree}` };
  if (!HEX_64.test(wantFiles)) return { ok: false, reason: `invalid expected files-sha256: ${expectedFilesSha256}` };

  const order = [...new Set((candidateShas || [targetSha]).filter(Boolean))];
  const reasons = [];

  for (const sha of order) {
    const list = Array.isArray(statusesBySha?.[sha]) ? statusesBySha[sha] : [];
    const latest = list.find((s) => s && s.context === RELEASE_FILES_CONTEXT);
    if (!latest) continue;

    if (sha === targetSha && latest.state !== "success") {
      return { ok: false, reason: `${RELEASE_FILES_CONTEXT} state is "${latest.state}" on target commit ${sha}` };
    }
    if (latest.state !== "success") {
      reasons.push(`state is "${latest.state}" on ${sha}`);
      continue;
    }
    const parsed = parseReleaseFilesDescription(latest.description);
    if (!parsed) {
      reasons.push(`invalid ${RELEASE_FILES_CONTEXT} description on ${sha}: "${latest.description ?? ""}"`);
      continue;
    }
    if (parsed.tree !== wantTree) {
      reasons.push(`tree=${parsed.tree} on ${sha} != target tree ${wantTree}`);
      continue;
    }
    if (parsed.filesSha256 !== wantFiles) {
      reasons.push(`files-sha256=${parsed.filesSha256} on ${sha} != draft files-sha256 ${wantFiles}`);
      continue;
    }
    return { ok: true, sha, tree: parsed.tree, filesSha256: parsed.filesSha256, description: latest.description };
  }

  return {
    ok: false,
    reason: reasons.length > 0
      ? reasons.join("; ")
      : `missing ${RELEASE_FILES_CONTEXT} commit status on ${targetSha} or same-tree parents`,
  };
}

/**
 * Verifies local files against `SHA256SUMS` + `files-sha256`, then posts the mandatory
 * `release-files` commit status (`tree=<40> files-sha256=<64>`) to GitHub.
 */
export function recordReleaseFilesStatus({
  repo,
  commit,
  treeSha = "",
  filesDir,
  metaDir,
  repoDir = process.cwd(),
  exec = execFileSync,
}) {
  const sumsPath = join(metaDir, "SHA256SUMS");
  const digestPath = join(metaDir, "files-sha256");
  if (!existsSync(sumsPath)) throw new Error(`missing SHA256SUMS in ${metaDir}`);
  if (!existsSync(digestPath)) throw new Error(`missing files-sha256 in ${metaDir}`);
  const sumsText = readFileSync(sumsPath, "utf8");
  const filesSha256 = normalizeHex(readFileSync(digestPath, "utf8"));
  const problems = verifyOwnBuildFiles(filesDir, sumsText, filesSha256);
  if (problems.length > 0) throw new Error(`refusing to post ${RELEASE_FILES_CONTEXT}: ${problems.join("; ")}`);

  const fullCommit = exec("git", ["-C", repoDir, "rev-parse", commit], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim().toLowerCase();
  const fullTree = treeSha
    ? normalizeHex(treeSha)
    : exec("git", ["-C", repoDir, "rev-parse", `${fullCommit}^{tree}`], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      }).trim().toLowerCase();

  const description = formatReleaseFilesDescription(fullTree, filesSha256);
  exec(
    "gh",
    [
      "api",
      "--method", "POST",
      `repos/${repo}/statuses/${fullCommit}`,
      "-f", "state=success",
      "-f", `context=${RELEASE_FILES_CONTEXT}`,
      "-f", `description=${description}`,
    ],
    { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
  );
  return { repo, commit: fullCommit, tree: fullTree, filesSha256, description };
}

/**
 * Verifies a downloaded draft release directory (`SHA256SUMS`, `files-sha256`, required installers,
 * and mandatory `release-files` commit status on `sha` or its same-tree parents when `repo && sha`).
 */
export function verifyDraftDir({
  tag,
  platform = "all",
  variant = "prod",
  filesDir,
  expectedFilesSha256 = "",
  repo = "",
  sha = "",
  repoDir = process.cwd(),
  exec = execFileSync,
}) {
  const sumsPath = join(filesDir, "SHA256SUMS");
  const digestPath = join(filesDir, "files-sha256");
  if (!existsSync(sumsPath)) return { ok: false, problems: [`missing SHA256SUMS in ${filesDir}`] };
  if (!existsSync(digestPath)) return { ok: false, problems: [`missing files-sha256 in ${filesDir}`] };

  const sumsText = readFileSync(sumsPath, "utf8");
  const draftDigest = normalizeHex(readFileSync(digestPath, "utf8"));
  const requiredNames = expectedPrimaryFiles(tag, platform, variant);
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
      const { targetSha, targetTree, candidateShas } = findSameTreeCommits(sha, repoDir, exec);
      const statusesBySha = {};
      for (const cand of candidateShas) {
        const raw = exec("gh", ["api", `repos/${repo}/commits/${cand}/statuses?per_page=50`], {
          encoding: "utf8",
          stdio: ["ignore", "pipe", "pipe"],
        });
        statusesBySha[cand] = JSON.parse(raw);
      }
      const statusCheck = evaluateReleaseFilesStatus({
        statusesBySha,
        candidateShas,
        targetSha,
        targetTree,
        expectedFilesSha256: draftDigest,
      });
      if (!statusCheck.ok) {
        problems.push(statusCheck.reason);
      }
    } catch (e) {
      problems.push(`failed to check ${RELEASE_FILES_CONTEXT} status for ${repo}@${sha}: ${e.message}`);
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

/** Resolves a macOS keychain name (e.g. `ks-release`) or path to its absolute file path. */
export function resolveKeychainPath(keychainName) {
  if (!keychainName) throw new Error("keychain name is required");
  if (keychainName.includes("/") || keychainName.includes("\\") || isAbsolute(keychainName)) return resolve(keychainName);
  if (keychainName.endsWith(".keychain-db") || keychainName.endsWith(".keychain")) {
    return join(homedir(), "Library/Keychains", keychainName);
  }
  return join(homedir(), "Library/Keychains", `${keychainName}.keychain-db`);
}

/** Parses `security list-keychains -d user` output into an array of file paths. */
export function parseKeychainList(output) {
  return String(output || "")
    .split(/\r?\n/)
    .map((line) => line.trim().replace(/^"/, "").replace(/"$/, ""))
    .filter(Boolean);
}

/**
 * Parses `security find-identity -p codesigning` lines into unique `{ sha1, name }[]`.
 * Without `-v`, `security` prints both "Matching identities" and "Valid identities only",
 * so deduplicate by `sha1` to avoid counting one trusted identity twice.
 */
export function parseCodesigningIdentities(output) {
  const found = [];
  const seen = new Set();
  for (const line of String(output || "").split(/\r?\n/)) {
    const m = /^\s*\d+\)\s+([0-9A-Fa-f]{40})\s+"([^"]+)"/.exec(line);
    if (!m) continue;
    const sha1 = m[1].toLowerCase();
    if (seen.has(sha1)) continue;
    seen.add(sha1);
    found.push({ sha1, name: m[2] });
  }
  return found;
}

/**
 * Adds `keychainName` to the front of the user keychain search list and unlocks it strictly
 * for the duration of `fn(kcPath)`, allowing up to `maxUnlockAttempts` (default 3) tries for
 * a typing mistake. Always restores the exact previous search list and locks the keychain in
 * `finally`, even when `fn` throws (Point 2, Correction 4).
 */
export function withSigningKeychain(keychainName, fn, { exec = execFileSync, unlock = null, maxUnlockAttempts = 3 } = {}) {
  const kcPath = resolveKeychainPath(keychainName);
  if (!existsSync(kcPath)) {
    throw new Error(`release signing keychain not found: ${kcPath} (run scripts/mac/setup-release-keychain.sh first)`);
  }
  const rawList = exec("security", ["list-keychains", "-d", "user"], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  const originalList = parseKeychainList(rawList);
  const withKc = [kcPath, ...originalList.filter((p) => p !== kcPath)];
  exec("security", ["list-keychains", "-d", "user", "-s", ...withKc], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  try {
    let lastErr = null;
    const tries = Math.max(1, maxUnlockAttempts);
    for (let attempt = 1; attempt <= tries; attempt++) {
      try {
        if (unlock) unlock(kcPath, attempt);
        else exec("security", ["unlock-keychain", kcPath], { stdio: "inherit" });
        lastErr = null;
        break;
      } catch (e) {
        lastErr = e;
        if (attempt < tries) {
          console.error(`Keychain unlock failed (attempt ${attempt} of ${tries}); try again.`);
        }
      }
    }
    if (lastErr) throw lastErr;
    return fn(kcPath);
  } finally {
    let restoreErr = null;
    try {
      exec("security", ["list-keychains", "-d", "user", "-s", ...originalList], {
        stdio: ["ignore", "pipe", "pipe"],
      });
    } catch (e) {
      restoreErr = e;
    }
    try {
      exec("security", ["lock-keychain", kcPath], {
        stdio: ["ignore", "pipe", "pipe"],
      });
    } catch {
      // Never mask original error or search-list restore error.
    }
    if (restoreErr) throw restoreErr;
  }
}

/**
 * Reads the single code-signing identity inside `keychainPath`, verifying it is valid/trusted
 * (unless `requireTrusted === false` for throw-away self-tests), and returns `{ sha1, sha256, name }`.
 * Never reads or prints any private key (Point 1).
 */
export function resolveKeychainSigningIdentity(keychainPath, { requireTrusted = true, exec = execFileSync } = {}) {
  const allOut = exec("security", ["find-identity", "-p", "codesigning", keychainPath], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  const allIds = parseCodesigningIdentities(allOut);
  if (allIds.length !== 1) {
    throw new Error(`expected exactly 1 code-signing identity in ${keychainPath}, found ${allIds.length}`);
  }
  const identity = allIds[0];
  if (requireTrusted) {
    const validOut = exec("security", ["find-identity", "-v", "-p", "codesigning", keychainPath], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    const validIds = parseCodesigningIdentities(validOut);
    if (!validIds.some((id) => id.sha1 === identity.sha1)) {
      throw new Error(`identity ${identity.sha1} ("${identity.name}") in ${keychainPath} is not trusted for code signing`);
    }
  }

  const allPems = exec("security", ["find-certificate", "-a", "-p", keychainPath], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  const blocks = allPems.match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/g) || [];
  const tmpDir = mkdtempSync(join(tmpdir(), "ks-kc-cert-"));
  try {
    for (let i = 0; i < blocks.length; i++) {
      const certFile = join(tmpDir, `cert-${i}.pem`);
      writeFileSync(certFile, `${blocks[i]}\n`, "utf8");
      const out1 = exec("openssl", ["x509", "-in", certFile, "-noout", "-fingerprint", "-sha1"], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      const m1 = /SHA1 Fingerprint=([0-9A-Fa-f:]+)/i.exec(out1);
      if (!m1 || normalizeHex(m1[1]) !== identity.sha1) continue;
      const out256 = exec("openssl", ["x509", "-in", certFile, "-noout", "-fingerprint", "-sha256"], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      const m256 = /SHA256 Fingerprint=([0-9A-Fa-f:]+)/i.exec(out256);
      if (!m256) throw new Error(`could not read SHA-256 fingerprint for identity ${identity.sha1}`);
      return { sha1: identity.sha1, sha256: normalizeHex(m256[1]), name: identity.name };
    }
    throw new Error(`could not find certificate matching SHA-1 ${identity.sha1} in ${keychainPath}`);
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

/**
 * Pre-compile macOS signing check (Correction 4): verifies without unlocking or asking for a
 * password that the release keychain exists, holds exactly one valid code-signing identity,
 * and matches the installed app's leaf SHA-256. Prints when the password will be prompted.
 */
export function preflightMacSigningCert({
  keychainName = "ks-release",
  refApp = "/Applications/Karya Code.app",
  requireTrusted = true,
  exec = execFileSync,
} = {}) {
  const kcPath = resolveKeychainPath(keychainName);
  if (!existsSync(kcPath)) {
    throw new Error(`release signing keychain not found: ${kcPath} (run scripts/mac/setup-release-keychain.sh first)`);
  }
  if (!existsSync(refApp)) {
    throw new Error(`reference installed app not found: ${refApp}`);
  }
  const resolved = resolveKeychainSigningIdentity(kcPath, { requireTrusted: false, exec });
  const appSha = readAppCertSha256(refApp, exec);
  const match = verifyMacCertMatch({ keychainCertSha256: resolved.sha256, installedAppCertSha256: appSha });
  if (!match.ok) throw new Error(match.problem);

  let trusted = true;
  let trustWarning = null;
  if (requireTrusted) {
    try {
      const validOut = exec("security", ["find-identity", "-v", "-p", "codesigning", kcPath], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      const validIds = parseCodesigningIdentities(validOut);
      if (!validIds.some((id) => id.sha1 === resolved.sha1)) {
        trusted = false;
        trustWarning = `WARNING: could not confirm code-signing trust for ${resolved.sha1} ("${resolved.name}") while keychain "${keychainName}" is locked/outside search list; trust will be enforced as a hard stop at signing.`;
      }
    } catch (e) {
      trusted = false;
      trustWarning = `WARNING: could not query code-signing trust for ${resolved.sha1} while keychain "${keychainName}" is locked/outside search list (${e.message}); trust will be enforced as a hard stop at signing.`;
    }
    if (trustWarning) console.warn(trustWarning);
  }

  console.log(`Mac signing preflight OK (keychain=${keychainName}, SHA-1=${resolved.sha1}, SHA-256 matches ${refApp}).`);
  console.log(`NOTE: The password for keychain "${keychainName}" will be asked for after about 2 minutes (once compilation finishes).`);
  return { kcPath, ...resolved, trusted, trustWarning };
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
    const m = /SHA256 Fingerprint=([0-9A-Fa-f:]+)/i.exec(out);
    if (!m) throw new Error(`could not parse SHA-256 fingerprint for ${appPath}`);
    return normalizeHex(m[1]);
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

/** Refuses the owner's development `~/.cargo` directory (Point 7). */
export function assertDedicatedReleaseCargoHome(cargoHome) {
  if (!cargoHome) throw new Error("release CARGO_HOME is required");
  const normalized = String(cargoHome).replaceAll("\\", "/").replace(/\/+$/, "");
  const homeNorm = homedir().replaceAll("\\", "/").replace(/\/+$/, "");
  if (normalized === `${homeNorm}/.cargo` || /\/\.cargo$/i.test(normalized)) {
    throw new Error(`refusing to use development Cargo folder "${cargoHome}"; use a dedicated release-only folder`);
  }
  return cargoHome;
}

/** Parses `Cargo.lock` into `Map<"<name>-<version>.crate", "<64-hex checksum>">` (Point 7). */
export function parseCargoLockChecksums(lockText) {
  const map = new Map();
  const blocks = String(lockText || "").split(/\r?\n\[\[package\]\]\r?\n/).slice(1);
  for (const block of blocks) {
    const name = /^name = "([^"]+)"/m.exec(block)?.[1];
    const version = /^version = "([^"]+)"/m.exec(block)?.[1];
    const checksum = /^checksum = "([0-9a-fA-F]{64})"/m.exec(block)?.[1];
    if (name && version && checksum) {
      map.set(`${name}-${version}.crate`, checksum.toLowerCase());
    }
  }
  return map;
}

/** Walks `registry/cache` recursively for `.crate` files. */
function findCrateFiles(cacheDir) {
  const found = [];
  if (!existsSync(cacheDir)) return found;
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile() && entry.name.endsWith(".crate")) found.push({ name: entry.name, path: full });
    }
  };
  walk(cacheDir);
  return found;
}

/**
 * Verifies every `.crate` file inside the dedicated release `cargoHome` matches its SHA-256
 * checksum in `Cargo.lock` before any build runs. Optionally prunes stale `.crate` files not
 * referenced by `Cargo.lock` (Point 7).
 */
export function verifyCargoCrateCache(cargoHome, lockText, { pruneStale = false } = {}) {
  assertDedicatedReleaseCargoHome(cargoHome);
  const expected = parseCargoLockChecksums(lockText);
  const cacheDir = join(cargoHome, "registry", "cache");
  const crates = findCrateFiles(cacheDir);
  const problems = [];
  let verifiedCount = 0;
  let prunedCount = 0;

  for (const crate of crates) {
    const want = expected.get(crate.name);
    if (!want) {
      if (pruneStale) {
        unlinkSync(crate.path);
        prunedCount++;
      } else {
        problems.push(`unexpected crate not in Cargo.lock: ${crate.name}`);
      }
      continue;
    }
    const got = sha256File(crate.path);
    if (got !== want) {
      problems.push(`checksum mismatch for ${crate.name}: got ${got}, expected ${want}`);
      continue;
    }
    verifiedCount++;
  }
  if (verifiedCount === 0) {
    problems.push(`no verified .crate files found in ${cacheDir}`);
  }
  return { ok: problems.length === 0, verifiedCount, prunedCount, problems };
}

/** Strict allowlist for remote Windows build directories before `Remove-Item -Recurse` (Point 6). */
export function isSafeRemoteBuildDir(path) {
  return /^C:\/ks-release-build\/karya-(?:prod|dev)-\d+\.\d+\.\d+-[0-9a-f]{7,40}-\d+$/.test(String(path || ""));
}

/** Reads free bytes on the filesystem containing `targetPath`. */
export function defaultFreeDiskBytes(targetPath = process.cwd()) {
  const s = statfsSync(targetPath);
  return Number(s.bavail) * Number(s.bsize);
}

/** Detects whether the host computer is on AC power and reads battery percentage when on battery. */
export function defaultPowerStatus(platform = process.platform, exec = execFileSync) {
  if (platform === "darwin") {
    const out = exec("pmset", ["-g", "batt"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
    const pctMatch = /(\d{1,3})%/.exec(out);
    const batteryPercent = pctMatch ? Number(pctMatch[1]) : null;
    if (/AC Power/i.test(out)) return { onAc: true, batteryPercent };
    if (/Battery Power/i.test(out)) return { onAc: false, batteryPercent };
    return { onAc: false, batteryPercent: null };
  }
  if (platform === "win32") {
    const out = exec(
      "powershell",
      [
        "-NoProfile",
        "-Command",
        "Add-Type -AssemblyName System.Windows.Forms; $p = [System.Windows.Forms.SystemInformation]::PowerStatus; \"$($p.PowerLineStatus)|$([math]::Floor($p.BatteryLifePercent * 100))\"",
      ],
      { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
    ).trim();
    const [status = "", pctRaw = ""] = out.split("|");
    const pct = /^\d{1,3}$/.test(pctRaw) && Number(pctRaw) <= 100 ? Number(pctRaw) : null;
    return { onAc: /^Online$/i.test(status), batteryPercent: pct };
  }
  return { onAc: true, batteryPercent: null };
}

/**
 * Battery rule (2026-12-25 06:32, Spec 23 §4.1):
 *   - AC power: OK.
 *   - On battery with >= 50%: OK, prints one line with the percentage.
 *   - On battery with < 50% or unreadable percentage: STOP.
 */
export function checkPowerStatus(power, minBatteryPercent = MIN_BATTERY_PERCENT) {
  if (!power || typeof power !== "object") {
    return { ok: false, notice: null, problem: "power status could not be read; refusing to build" };
  }
  if (power.onAc) return { ok: true, notice: null, problem: null };
  const pct = power.batteryPercent;
  if (typeof pct !== "number" || !Number.isFinite(pct) || pct < 0 || pct > 100) {
    return { ok: false, notice: null, problem: "computer is on battery power and battery percentage could not be read; connect AC charger" };
  }
  if (pct < minBatteryPercent) {
    return { ok: false, notice: null, problem: `computer is on battery power at ${pct}% (minimum ${minBatteryPercent}%); connect AC charger` };
  }
  return { ok: true, notice: `Power: on battery at ${pct}% (>= ${minBatteryPercent}%), continuing.`, problem: null };
}

/**
 * Runs `scripts/windows-build-setup.ps1` on `winHost` via `scp` + PowerShell (Point 6),
 * checking AC power (`Online`), `>= 20 GB` free disk, and all required tools.
 */
export function runRemoteWindowsPreflight(repoDir, winHost, exec = execFileSync) {
  const setupSrc = join(repoDir, "scripts/windows-build-setup.ps1");
  if (!existsSync(setupSrc)) throw new Error(`missing Windows setup script: ${setupSrc}`);
  const remoteScript = `${REMOTE_BUILD_ROOT}/preflight-${Date.now()}.ps1`;
  exec("ssh", [winHost, `powershell -NoProfile -Command "New-Item -ItemType Directory -Force -Path '${REMOTE_BUILD_ROOT}' | Out-Null"`], { stdio: "inherit" });
  try {
    exec("scp", [setupSrc, `${winHost}:${remoteScript}`], { stdio: "inherit" });
    exec("ssh", [winHost, `powershell -NoProfile -ExecutionPolicy Bypass -File "${remoteScript}" -MinFreeGB 20`], { stdio: "inherit" });
  } finally {
    try {
      exec("ssh", [winHost, `powershell -NoProfile -Command "Remove-Item -LiteralPath '${remoteScript}' -Force -ErrorAction SilentlyContinue"`], {
        stdio: ["ignore", "pipe", "pipe"],
      });
    } catch {
      // Best-effort cleanup of temp preflight script only.
    }
  }
}

/**
 * Spec 23 §4.1 preflight checks: refuses dirty tree, unpushed commit, battery below 50%
 * (or unreadable battery percentage), or < 20 GB free.
 */
export function runPreflight({
  repoDir = process.cwd(),
  commit = "HEAD",
  minFreeBytes = MIN_FREE_DISK_BYTES,
  isDirty = null,
  isPushed = null,
  powerStatus = null,
  isOnAcPower = null,
  freeDiskBytes = null,
  exec = execFileSync,
} = {}) {
  const problems = [];
  const notices = [];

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

  const power = powerStatus !== null
    ? powerStatus
    : isOnAcPower !== null
      ? { onAc: Boolean(isOnAcPower), batteryPercent: null }
      : defaultPowerStatus();
  const powerRes = checkPowerStatus(power);
  if (powerRes.notice) {
    notices.push(powerRes.notice);
    console.log(powerRes.notice);
  }
  if (!powerRes.ok) problems.push(powerRes.problem);

  const freeBytes = freeDiskBytes !== null ? freeDiskBytes : defaultFreeDiskBytes(repoDir);
  if (!(freeBytes >= minFreeBytes)) {
    const freeGb = (freeBytes / (1024 ** 3)).toFixed(2);
    const minGb = (minFreeBytes / (1024 ** 3)).toFixed(0);
    problems.push(`insufficient free disk space: ${freeGb} GB free (minimum ${minGb} GB)`);
  }

  return { ok: problems.length === 0, commit: resolvedCommit, freeBytes, notices, problems };
}

/**
 * D45 isolated clean-build environment: fresh Cargo target directory per build, dedicated
 * release-only Cargo home (downloads), and cleared shared compiler/native cache variables.
 */
export function isolatedBuildEnv(workRoot, cargoHome = null) {
  const root = resolve(workRoot);
  const chosenCargoHome = cargoHome ? assertDedicatedReleaseCargoHome(cargoHome) : join(root, "cargo-home");
  return {
    sourceDir: join(root, "src"),
    targetDir: join(root, "cargo-target"),
    cargoHome: chosenCargoHome,
    outDir: join(root, "out"),
    metaDir: join(root, "meta"),
    env: {
      CARGO_TARGET_DIR: join(root, "cargo-target"),
      CARGO_HOME: chosenCargoHome,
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
  cargoHome = null,
  splitCargoBuild = true,
  keychainName = "ks-release",
  refApp = "/Applications/Karya Code.app",
}) {
  if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) throw new Error(`invalid version: ${version}`);
  if (!os || !["macos", "windows"].includes(os)) throw new Error(`os must be macos or windows, got ${os}`);
  if (!["prod", "dev"].includes(variant)) throw new Error(`variant must be prod or dev, got ${variant}`);
  const iso = isolatedBuildEnv(workRoot, cargoHome);
  const appFeatures = variant === "dev" ? ["--features", "ks-selftest"] : [];
  const extFeatures = variant === "dev"
    ? ["--features", "ks-code-browser/dev,ks-code-computer/dev,ks-code-voice/engine"]
    : ["--features", "ks-code-voice/engine"];
  const cargoSteps = splitCargoBuild
    ? [
      { name: "cargo-build-app", cmd: ["cargo", "build", "--locked", "--release", ...appFeatures], cwd: iso.sourceDir },
      {
        name: "cargo-build-extensions",
        cmd: [
          "cargo", "build", "--locked", "--release",
          "-p", "ks-code-browser", "-p", "ks-code-computer", "-p", "ks-code-connected", "-p", "ks-code-codesweep", "-p", "ks-code-voice",
          ...extFeatures,
        ],
        cwd: iso.sourceDir,
      },
    ]
    : [
      { name: "cargo-build-all", cmd: ["cargo", ...cargoBuildAllArgs(variant)], cwd: iso.sourceDir },
    ];
  const steps = [
    { name: "git-archive", cmd: ["git", "archive", "--format=tar", commit], cwd: workRoot },
    { name: "npm-ci", cmd: ["npm", "ci"], cwd: iso.sourceDir },
    { name: "set-version", cmd: ["node", "scripts/set-version.mjs", `v${version}`], cwd: iso.sourceDir },
    ...cargoSteps,
  ];
  const prefix = variant === "dev" ? `ks-code-dev-${version}` : `ks-code-v${version}`;
  if (os === "macos") {
    const appName = variant === "dev" ? "Karya Code DEV.app" : "Karya Code.app";
    const appBundle = join(iso.targetDir, "app", appName);
    const dmgFile = join(iso.outDir, `${prefix}-macos-arm64.dmg`);
    steps.push({ name: "make-app", cmd: ["sh", "desktop/mac/make-app.sh", variant, join(iso.targetDir, "app")], cwd: iso.sourceDir });
    if (variant === "prod") {
      steps.push(
        { name: "verify-mac-cert-match", phase: "signing", keychain: keychainName, installedApp: refApp },
        { name: "sign-app", phase: "signing", cmd: ["sh", "scripts/mac/sign-app.sh", appBundle, "<resolved-sha1>"], cwd: iso.sourceDir, keychain: keychainName },
        { name: "verify-signed", phase: "signing", cmd: ["sh", "scripts/mac/verify-signed.sh", appBundle, "<resolved-sha1>"], cwd: iso.sourceDir, keychain: keychainName },
        { name: "pack-extensions", phase: "signing", cmd: ["node", "scripts/pack-archives.mjs", "prod", "macos", iso.outDir, "--sign", "<resolved-sha1>"], cwd: iso.sourceDir, keychain: keychainName },
      );
    } else {
      steps.push(
        { name: "sign-app-adhoc", cmd: ["codesign", "--force", "--deep", "--sign", "-", appBundle], cwd: iso.sourceDir },
        { name: "pack-extensions", cmd: ["node", "scripts/pack-archives.mjs", "dev", "macos", iso.outDir], cwd: iso.sourceDir },
      );
    }
    steps.push(
      { name: "check-app-version", cmd: ["/usr/libexec/PlistBuddy", "-c", "Print :CFBundleShortVersionString", join(appBundle, "Contents/Info.plist")], cwd: iso.sourceDir },
      { name: "make-dmg", cmd: ["sh", "desktop/mac/make-dmg.sh", appBundle, dmgFile], cwd: iso.sourceDir },
      { name: "verify-dmg-identity", cmd: ["node", RELEASE_BUILD_VERIFY_TOOL, "identity"], cwd: iso.sourceDir },
    );
  } else {
    const msiFile = join(iso.outDir, `${prefix}-windows-x64.msi`);
    steps.push(
      { name: "make-msi", cmd: [GIT_BASH_WIN, "desktop/windows/make-msi.sh", variant, msiFile], cwd: iso.sourceDir },
      { name: "pack-extensions", cmd: ["node", "scripts/pack-archives.mjs", variant, "windows", iso.outDir], cwd: iso.sourceDir },
      { name: "verify-msi-identity", cmd: ["node", RELEASE_BUILD_VERIFY_TOOL, "identity"], cwd: iso.sourceDir },
    );
  }
  return { app: "karya-code", version, variant, commit, os, isolated: iso, steps };
}

/**
 * Generates the LF-terminated bash script uploaded to `Sumit-PC` via `scp` (Points 6, 7, 8 & Spec 43).
 */
export function buildWindowsRemoteScript({
  remoteBase,
  winCargoHome = DEFAULT_WIN_CARGO_HOME,
  winTargetCacheRoot = DEFAULT_WIN_TARGET_CACHE_ROOT,
  useTargetCache = true,
  splitCargoBuild = true,
  warmOnly = false,
  version,
  variant = "prod",
  hasPreviousMsi = false,
  cargoLockSha = "",
  repo = "kslabs-apps/karya-code",
}) {
  if (cargoLockSha && !/^[0-9a-f]{64}$/.test(cargoLockSha)) throw new Error(`invalid Cargo.lock SHA-256: ${cargoLockSha}`);
  if (!isSafeRemoteBuildDir(remoteBase)) {
    throw new Error(`unsafe remote build directory: ${remoteBase}`);
  }
  if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) throw new Error(`invalid version: ${version}`);
  if (!["prod", "dev"].includes(variant)) throw new Error(`invalid variant: ${variant}`);
  const appFeat = variant === "dev" ? "--features ks-selftest" : "";
  const extFeat = variant === "dev"
    ? "--features ks-code-browser/dev,ks-code-computer/dev,ks-code-voice/engine"
    : "--features ks-code-voice/engine";
  const allFeat = cargoBuildFeatures(variant);
  const cargoBuildAllCmd = `cargo ${cargoBuildAllArgs(variant).join(" ")}`;
  const cleanWorkspaceCmd = `cargo clean --release ${WORKSPACE_CRATES.flatMap((c) => ["-p", c]).join(" ")}`;
  const prefix = variant === "dev" ? `ks-code-dev-${version}` : `ks-code-v${version}`;
  const msiName = `${prefix}-windows-x64.msi`;
  const verifyMode = variant === "dev" ? "--report" : "";
  const prevArg = hasPreviousMsi ? `--previous "$RB_POSIX/previous"` : "";
  const cacheFeaturesKey = splitCargoBuild ? `parallel:${allFeat}` : `all:${allFeat}`;
  const cacheSetupLines = useTargetCache
    ? [
      `CACHE_ROOT_WIN='${winTargetCacheRoot}'`,
      'CACHE_ROOT_POSIX="$(cygpath -u "$CACHE_ROOT_WIN")"',
      'mkdir -p "$CACHE_ROOT_POSIX"',
      `CACHE_NAME="$(node scripts/release-build.mjs target-cache-key --variant "${variant}" --features "${cacheFeaturesKey}" --lock Cargo.lock --cargo-toml Cargo.toml --config .cargo/config.toml)"`,
      'CACHE_WIN="$CACHE_ROOT_WIN/$CACHE_NAME"',
      'CACHE_POSIX="$CACHE_ROOT_POSIX/$CACHE_NAME"',
      `if [ -f "$CACHE_POSIX/${TARGET_CACHE_MARKER}" ]; then`,
      '  CACHE_HIT=true',
      '  echo "[win] target-cache HIT: $CACHE_NAME"',
      'else',
      '  CACHE_HIT=false',
      '  echo "[win] target-cache MISS: $CACHE_NAME"',
      '  mkdir -p "$CACHE_POSIX"',
      'fi',
      'export CARGO_TARGET_DIR="$CACHE_WIN"',
      'CARGO_TARGET_POSIX="$CACHE_POSIX"',
      `step write_cache_marker node scripts/release-build.mjs write-cache-marker --dir "$CACHE_WIN" --key "$CACHE_NAME" --variant "${variant}"`,
      `if [ "$CACHE_HIT" = "true" ]; then step clean_workspace ${cleanWorkspaceCmd}; fi`,
      ...(splitCargoBuild
        ? [`if [ "$CACHE_HIT" = "true" ] && [ -d "$CARGO_TARGET_POSIX/ext" ]; then step clean_workspace_ext env CARGO_TARGET_DIR="$CARGO_TARGET_DIR/ext" ${cleanWorkspaceCmd}; fi`]
        : []),
    ]
    : [
      'CACHE_NAME=""',
      "CACHE_HIT=false",
      'export CARGO_TARGET_DIR="$RB_WIN/cargo-target"',
      'CARGO_TARGET_POSIX="$RB_POSIX/cargo-target"',
      'mkdir -p "$CARGO_TARGET_POSIX"',
    ];
  const pruneLines = useTargetCache
    ? [`step prune_target_cache node scripts/release-build.mjs prune-target-cache --cache-root "$CACHE_ROOT_WIN" --variant "${variant}" --keep ${TARGET_CACHE_KEEP} --active "$CACHE_NAME"`]
    : [];
  const cargoLines = splitCargoBuild
    ? [
      // Side by side: neither needs the other, and each has its own target folder, so Cargo's lock never holds one up.
      // The app is the longer one, so the extensions only get the processor time that it leaves (Windows priority "Idle").
      // Both in the background, where `set -e` still ends a failed step; the first failure is reported after both ended.
      `( ${`step cargo_build_app cargo build --locked --release ${appFeat}`.trimEnd()} ) & APP_PID=$!`,
      `( step cargo_build_ext nice -n 19 env CARGO_TARGET_DIR="$CARGO_TARGET_DIR/ext" cargo build --locked --release -p ks-code-browser -p ks-code-computer -p ks-code-connected -p ks-code-codesweep -p ks-code-voice ${extFeat} ) & EXT_PID=$!`,
      "BUILD_RC=0",
      'wait "$APP_PID" || BUILD_RC=1',
      'wait "$EXT_PID" || BUILD_RC=1',
      'if [ "$BUILD_RC" != 0 ]; then echo "[win] cargo build FAILED" >&2; exit 1; fi',
      `for f in ${WINDOWS_EXTENSION_PROGRAMS.join(" ")}; do cp "$CARGO_TARGET_POSIX/ext/release/$f" "$CARGO_TARGET_POSIX/release/$f"; done`,
    ]
    : [
      `step cargo_build_all ${cargoBuildAllCmd}`,
    ];
  const prodCheckLines = variant === "prod" && !warmOnly
    ? [
      'step check_prod_app node scripts/check-production.mjs "$CARGO_TARGET_DIR/release/ks-code.exe"',
      'step check_prod_cli node scripts/check-production.mjs "$CARGO_TARGET_DIR/release/karya.exe"',
      'node -e \'const fs=require("fs");const app=fs.readFileSync(process.argv[1]);const voice=fs.readFileSync(process.argv[2]);for(const sym of ["ggml_backend","whisper_init_from_file","whisper_full"]){if(app.includes(sym)){console.error("ks-code.exe unexpectedly contains "+sym);process.exit(1);}if(!voice.includes(sym)){console.error("karya-voice.exe missing "+sym);process.exit(1);}}console.log("[win] feature isolation OK (no whisper/ggml engine in ks-code.exe, present in karya-voice.exe)");\' "$CARGO_TARGET_DIR/release/ks-code.exe" "$CARGO_TARGET_DIR/release/karya-voice.exe"',
    ]
    : [];
  const packageLines = warmOnly
    ? []
    : [
      'mkdir -p target',
      'cleanup_junction() { if [ -e "$RB_POSIX/src/target/release" ]; then cmd //c "rmdir \\"$(cygpath -w "$RB_WIN/src/target/release")\\"" >/dev/null 2>&1 || true; fi; }',
      "trap cleanup_junction EXIT",
      'if [ ! -e target/release ]; then cmd //c "mklink /J target\\\\release $(cygpath -w "$CARGO_TARGET_DIR/release")"; fi',
      `step make_msi sh desktop/windows/make-msi.sh "${variant}" "$RB_WIN/out/${msiName}"`,
      `step pack_extensions node scripts/pack-archives.mjs "${variant}" windows "$RB_WIN/out"`,
      'mkdir -p "$RB_POSIX/verify/files"',
      `cp "$RB_POSIX/out/${msiName}" "$RB_POSIX/verify/files/${msiName}"`,
      `step verify_identity node ${RELEASE_BUILD_VERIFY_TOOL} identity --dir "$RB_POSIX/verify" ${prevArg} --repo "${repo}" --tag "v${version}" --version "${version}" --only windows-x64 ${verifyMode}`.replace(/\s+/g, " ").trim(),
      "cleanup_junction",
      'cd "$RB_POSIX/out"',
      'rm -f "$RB_POSIX/win-sums.txt"',
      'for f in $(ls | LC_ALL=C sort); do',
      '  case "$f" in SHA256SUMS|SHA256SUMS.sig|files-sha256) continue ;; esac',
      '  [ -f "$f" ] && sha256sum "$f" >> "$RB_POSIX/win-sums.txt"',
      "done",
    ];

  return [
    "#!/usr/bin/env bash",
    "set -euo pipefail",
    `RB_WIN='${remoteBase}'`,
    `WIN_CARGO_HOME='${winCargoHome}'`,
    'RB_POSIX="$(cygpath -u "$RB_WIN")"',
    'CARGO_POSIX="$(cygpath -u "$WIN_CARGO_HOME")"',
    'export PATH="$HOME/.cargo/bin:$PATH"',
    'if [ -z "${WIX:-}" ]; then export WIX=\'C:\\Program Files (x86)\\WiX Toolset v3.14\\\'; fi',
    'export CARGO_HOME="$WIN_CARGO_HOME"',
    'export RUSTC_WRAPPER=""',
    'export SCCACHE_DIR=""',
    'export STREAMFLIX_FFMPEG_CACHE=""',
    "t_start=$(date +%s)",
    'METRICS_STEPS="$RB_POSIX/win-steps.tsv"',
    ': > "$METRICS_STEPS"',
    'step() { local name="$1"; shift; local s=$(date +%s); echo "[win] START $name"; "$@"; local d=$(( $(date +%s) - s )); echo "$name\t$d" >> "$METRICS_STEPS"; echo "[win] DONE $name (${d}s)"; }',
    'mkdir -p "$RB_POSIX/src" "$RB_POSIX/out" "$CARGO_POSIX"',
    'step extract tar -xf "$RB_POSIX/src.tar" -C "$RB_POSIX/src"',
    // Until they are verified below, nothing may say that the crates are there.
    `rm -f "$CARGO_POSIX/${CARGO_CACHE_LOCK_MARKER}"`,
    'if [ -f "$RB_POSIX/cargo-cache.tar" ]; then',
    '  step unpack_cargo_cache bash -c \'rm -rf "$1/registry/src" "$1/git/checkouts" && tar -xf "$2/cargo-cache.tar" -C "$1"\' _ "$CARGO_POSIX" "$RB_POSIX"',
    "else",
    '  rm -rf "$CARGO_POSIX/registry/src" "$CARGO_POSIX/git/checkouts"',
    "fi",
    'cd "$RB_POSIX/src"',
    'step npm_ci npm ci',
    'step verify_cargo_cache node scripts/release-build.mjs verify-cargo-cache --cargo-home "$WIN_CARGO_HOME" --lock Cargo.lock --prune-stale',
    // Only after every .crate matched Cargo.lock: the next build with the same lock need not upload them again.
    ...(cargoLockSha ? [`printf '%s' '${cargoLockSha}' > "$CARGO_POSIX/${CARGO_CACHE_LOCK_MARKER}"`] : []),
    ...cacheSetupLines,
    ...(warmOnly ? [] : [`step set_version node scripts/set-version.mjs "v${version}"`]),
    ...cargoLines,
    ...pruneLines,
    ...prodCheckLines,
    ...packageLines,
    `node -e 'const fs=require("fs");const path=require("path");const steps={};for(const line of fs.readFileSync(process.argv[1],"utf8").split(/\\r?\\n/)){if(!line)continue;const[k,v]=line.split("\\t");if(k)steps[k]=Number(v);}const sizes={};const rel=process.argv[2];for(const f of ["ks-code.exe","karya.exe","karya-logs.exe","karya-browser.exe","karya-computer.exe","karya-connected.exe","karya-codesweep.exe","karya-voice.exe"]){const p=path.join(rel,f);if(fs.existsSync(p))sizes[f]=fs.statSync(p).size;}const out=process.argv[3];if(fs.existsSync(out)){for(const f of fs.readdirSync(out)){if(["SHA256SUMS","SHA256SUMS.sig","files-sha256"].includes(f))continue;const p=path.join(out,f);if(fs.statSync(p).isFile())sizes[f]=fs.statSync(p).size;}}const meta={targetCache:{enabled:process.argv[4]==="true",hit:process.argv[5]==="true",key:process.argv[6]||null},steps,sizes,totalSeconds:Number(process.argv[7])};fs.writeFileSync(process.argv[8],JSON.stringify(meta,null,2)+"\\n");' "$RB_WIN/win-steps.tsv" "$CARGO_TARGET_DIR/release" "$RB_WIN/out" "${useTargetCache}" "$CACHE_HIT" "$CACHE_NAME" "$(( $(date +%s) - t_start ))" "$RB_WIN/win-metrics.json"`,
    'echo "[win] TOTAL ($(( $(date +%s) - t_start ))s)"',
    "",
  ].join("\n");
}

function timedStep(label, fn) {
  const start = Date.now();
  console.log(`[mac] START ${label}`);
  const result = fn();
  const secs = ((Date.now() - start) / 1000).toFixed(1);
  console.log(`[mac] DONE ${label} (${secs}s)`);
  return { result, secs: Number(secs) };
}

/**
 * Prepares the dedicated release-only Cargo cache on Mac (fetching for all requested platforms,
 * clearing `registry/src`, and verifying every `.crate` against `Cargo.lock` — Point 7).
 */
function prepareMacCargoCache({ repoDir, commit, platform, macCargoHome, tempRoot, timings }) {
  assertDedicatedReleaseCargoHome(macCargoHome);
  mkdirSync(macCargoHome, { recursive: true });
  const srcDir = join(tempRoot, "fetch-src");
  rmSync(srcDir, { recursive: true, force: true });
  extractCleanArchive(repoDir, commit, srcDir);

  const targets = [];
  if (platform === "macos" || platform === "all") targets.push("aarch64-apple-darwin");
  if (platform === "windows" || platform === "all") targets.push("x86_64-pc-windows-msvc");

  const env = {
    ...process.env,
    CARGO_HOME: macCargoHome,
    RUSTC_WRAPPER: "",
    SCCACHE_DIR: "",
    STREAMFLIX_FFMPEG_CACHE: "",
  };
  for (const target of targets) {
    timings[`cargo_fetch_${target}`] = timedStep(`cargo_fetch_${target}`, () =>
      execFileSync("cargo", ["fetch", "--locked", "--target", target], { cwd: srcDir, env, stdio: "inherit" }),
    ).secs;
  }

  rmSync(join(macCargoHome, "registry", "src"), { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  rmSync(join(macCargoHome, "git", "checkouts"), { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  const lockText = readFileSync(join(srcDir, "Cargo.lock"), "utf8");
  const check = verifyCargoCrateCache(macCargoHome, lockText, { pruneStale: true });
  if (!check.ok) {
    throw new Error(`release Cargo cache verification failed: ${check.problems.join("; ")}`);
  }
  console.log(`[mac] verified ${check.verifiedCount} .crate file(s) against Cargo.lock (pruned ${check.prunedCount} stale)`);

  let cacheTar = null;
  if (platform === "windows" || platform === "all") {
    cacheTar = join(tempRoot, "cargo-cache.tar");
    const items = ["registry/cache", "registry/index"].filter((p) => existsSync(join(macCargoHome, p)));
    timings.pack_cargo_cache = timedStep("pack_cargo_cache", () =>
      execFileSync("tar", ["-cf", cacheTar, "-C", macCargoHome, ...items], {
        env: { ...process.env, COPYFILE_DISABLE: "1" },
        stdio: "inherit",
      }),
    ).secs;
  }
  rmSync(srcDir, { recursive: true, force: true });
  return { cacheTar, verifiedCount: check.verifiedCount };
}

/**
 * Executes a real local macOS build from a clean `git archive` with D45 isolated target dir and
 * dedicated release Cargo home. For `prod`, unlocks `ks-release` strictly during the signing steps,
 * checks SHA-256 against `refApp`, passes the resolved SHA-1 (not CN) to signing scripts, locks
 * and removes `ks-release` afterwards, verifies app version & signature, builds DMG, and runs
 * `release-verify.mjs identity` without installing.
 */
function runLocalMacBuild({
  repoDir,
  version,
  commit,
  variant,
  workRoot,
  cargoHome,
  splitCargoBuild = true,
  keychainName,
  refApp,
  repo,
  outDir,
  timings,
}) {
  const plan = buildPlan({ version, commit, os: "macos", variant, workRoot, cargoHome, splitCargoBuild, keychainName, refApp });
  const iso = plan.isolated;
  rmSync(workRoot, { recursive: true, force: true });
  rmSync(join(iso.cargoHome, "registry", "src"), { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  rmSync(join(iso.cargoHome, "git", "checkouts"), { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  mkdirSync(iso.outDir, { recursive: true });
  timings.mac_extract = timedStep("extract", () => extractCleanArchive(repoDir, commit, iso.sourceDir)).secs;

  const env = { ...process.env, ...iso.env };
  const run = (cmd, args) => execFileSync(cmd, args, { cwd: iso.sourceDir, env, stdio: "inherit" });
  const byName = new Map(plan.steps.map((s) => [s.name, s]));
  const buildStepNames = splitCargoBuild
    ? ["npm-ci", "set-version", "cargo-build-app", "cargo-build-extensions"]
    : ["npm-ci", "set-version", "cargo-build-all"];

  for (const name of buildStepNames) {
    const [exe, ...args] = byName.get(name).cmd;
    timings[`mac_${name}`] = timedStep(name, () => run(exe, args)).secs;
  }

  // make-app.sh and pack-archives.mjs read target/release/* even with custom CARGO_TARGET_DIR.
  const localTarget = join(iso.sourceDir, "target");
  const linkPath = join(localTarget, "release");
  mkdirSync(localTarget, { recursive: true });
  if (!existsSync(linkPath)) symlinkSync(join(iso.targetDir, "release"), linkPath, "dir");

  const makeAppStep = byName.get("make-app");
  timings.mac_make_app = timedStep("make-app", () => run(makeAppStep.cmd[0], makeAppStep.cmd.slice(1))).secs;

  const appName = variant === "dev" ? "Karya Code DEV.app" : "Karya Code.app";
  const appBundle = join(iso.targetDir, "app", appName);

  if (variant === "prod") {
    timings.mac_sign = timedStep("sign-with-ks-release", () =>
      withSigningKeychain(keychainName, (kcPath) => {
        const resolved = resolveKeychainSigningIdentity(kcPath, { requireTrusted: true });
        const appSha = readAppCertSha256(refApp);
        const match = verifyMacCertMatch({ keychainCertSha256: resolved.sha256, installedAppCertSha256: appSha });
        if (!match.ok) throw new Error(match.problem);
        console.log(`[mac] cert SHA-256 matched ${refApp}; signing with SHA-1 ${resolved.sha1}`);
        run("sh", ["scripts/mac/sign-app.sh", appBundle, resolved.sha1]);
        run("sh", ["scripts/mac/verify-signed.sh", appBundle, resolved.sha1]);
        run("node", ["scripts/pack-archives.mjs", "prod", "macos", iso.outDir, "--sign", resolved.sha1]);
      }),
    ).secs;
  } else {
    for (const name of ["sign-app-adhoc", "pack-extensions"]) {
      const [exe, ...args] = byName.get(name).cmd;
      timings[`mac_${name}`] = timedStep(name, () => run(exe, args)).secs;
    }
  }

  // Point 8: "The app has the version" + codesign verification before DMG.
  timings.mac_check_version = timedStep("check-app-version", () => {
    const got = execFileSync("/usr/libexec/PlistBuddy", ["-c", "Print :CFBundleShortVersionString", join(appBundle, "Contents/Info.plist")], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    if (got !== version) throw new Error(`app version ${got}, expected ${version}`);
    run("codesign", ["--verify", "--deep", "--strict", appBundle]);
  }).secs;

  const makeDmgStep = byName.get("make-dmg");
  const dmgFile = makeDmgStep.cmd[3];
  timings.mac_make_dmg = timedStep("make-dmg", () => run(makeDmgStep.cmd[0], makeDmgStep.cmd.slice(1))).secs;

  // Point 8: release-verify.mjs identity without installing.
  timings.mac_verify_identity = timedStep("verify-dmg-identity", () => {
    const vDir = mkdtempSync(join(tmpdir(), "ks-mac-id-"));
    try {
      const stageDir = join(vDir, "release");
      const filesDir = join(stageDir, "files");
      mkdirSync(filesDir, { recursive: true });
      const dmgName = expectedPrimaryFiles(`v${version}`, "mac", variant)[0];
      copyFileSync(dmgFile, join(filesDir, dmgName));
      const baseArgs = ["--dir", stageDir, "--repo", repo, "--tag", `v${version}`, "--version", version, "--only", "macos-arm64"];
      withReleaseVerifyTool(iso.sourceDir, (tool) => {
        if (variant === "prod") {
          const prevDir = join(vDir, "previous");
          run("node", [tool, "previous", "--previous", prevDir, ...baseArgs]);
          run("node", [tool, "identity", "--previous", prevDir, ...baseArgs]);
        } else {
          run("node", [tool, "identity", ...baseArgs, "--report"]);
        }
      });
    } finally {
      rmSync(vDir, { recursive: true, force: true });
    }
  }).secs;

  mkdirSync(outDir, { recursive: true });
  for (const f of readdirSync(iso.outDir)) {
    if (IGNORED_META_FILES.has(f)) continue;
    copyFileSync(join(iso.outDir, f), join(outDir, f));
  }
  if (variant === "dev") {
    const dmgName = expectedPrimaryFiles(`v${version}`, "mac", variant)[0];
    console.log(`KS_DEV_DMG=${join(outDir, dmgName)}`);
  }
}

/**
 * Whether the Windows release Cargo home already holds the verified crates of this `Cargo.lock`. Any doubt means no:
 * they are uploaded then. The remote script checks every .crate against `Cargo.lock` in both cases.
 */
export function remoteHasCargoCache({ winHost, winCargoHome, cargoLockSha, exec = execFileSync }) {
  if (!/^[0-9a-f]{64}$/.test(cargoLockSha || "")) return false;
  try {
    const kept = exec(
      "ssh",
      [winHost, `powershell -NoProfile -Command "Get-Content -Raw -LiteralPath '${winCargoHome}/${CARGO_CACHE_LOCK_MARKER}' -ErrorAction SilentlyContinue"`],
      { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
    );
    return String(kept).trim() === cargoLockSha;
  } catch {
    return false;
  }
}

/**
 * Executes a real Windows build on `winHost` over SSH using an uploaded bash script file (`scp`),
 * transfers the Mac-fetched verified Cargo cache, verifies every fetched artifact SHA-256 against
 * `win-sums.txt`, and always removes ONLY `remoteBase` afterwards (Points 6, 7, 8).
 */
function runRemoteWindowsBuild({
  repoDir,
  version,
  commit,
  variant,
  winHost,
  winCargoHome,
  winTargetCacheRoot = DEFAULT_WIN_TARGET_CACHE_ROOT,
  useTargetCache = true,
  splitCargoBuild = true,
  warmOnly = false,
  cacheTar,
  repo,
  outDir,
  timings,
}) {
  assertDedicatedReleaseCargoHome(winCargoHome);
  const tag = `karya-${variant}-${version}-${commit.slice(0, 12)}-${Date.now()}`;
  const remoteBase = `${REMOTE_BUILD_ROOT}/${tag}`;
  if (!isSafeRemoteBuildDir(remoteBase)) throw new Error(`unsafe remote build directory: ${remoteBase}`);

  const localTmp = mkdtempSync(join(tmpdir(), "ks-win-arch-"));
  const tarPath = join(localTmp, "src.tar");
  const scriptPath = join(localTmp, "build-win.sh");
  const stageDir = join(localTmp, "fetched");
  let winMetrics = null;
  try {
    execFileSync("git", ["-C", repoDir, "archive", "--format=tar", "-o", tarPath, commit], { stdio: "inherit" });

    let prevLocalFile = null;
    if (variant === "prod" && !warmOnly) {
      const msiName = expectedPrimaryFiles(`v${version}`, "windows", "prod")[0];
      const prevStage = join(localTmp, "prev-stage");
      const prevOut = join(localTmp, "prev-out");
      mkdirSync(join(prevStage, "files"), { recursive: true });
      writeFileSync(join(prevStage, "files", msiName), "");
      withReleaseVerifyTool(repoDir, (tool) => {
        execFileSync(
          "node",
          [tool, "previous", "--dir", prevStage, "--previous", prevOut, "--repo", repo, "--tag", `v${version}`, "--version", version, "--only", "windows-x64"],
          { stdio: "inherit" },
        );
      });
      const bucket = join(prevOut, msiName);
      if (existsSync(bucket)) {
        const files = readdirSync(bucket);
        if (files.length > 0) prevLocalFile = { msiName, fileName: files[0], fullPath: join(bucket, files[0]) };
      }
    }

    const cargoLockSha = sha256Bytes(execFileSync("git", ["-C", repoDir, "show", `${commit}:Cargo.lock`], { maxBuffer: 64 * 1024 * 1024 }));
    const cratesThere = remoteHasCargoCache({ winHost, winCargoHome, cargoLockSha });
    console.log(`[win] crates of this Cargo.lock already on ${winHost}: ${cratesThere ? "yes, not uploaded again" : "no, uploading"}`);

    const scriptContent = buildWindowsRemoteScript({
      remoteBase,
      winCargoHome,
      winTargetCacheRoot,
      useTargetCache,
      splitCargoBuild,
      warmOnly,
      version,
      variant,
      hasPreviousMsi: Boolean(prevLocalFile),
      cargoLockSha,
      repo,
    });
    writeFileSync(scriptPath, scriptContent, "utf8");

    const remoteDirs = [`'${remoteBase}/src'`, `'${remoteBase}/out'`, `'${winCargoHome}'`];
    if (!useTargetCache) remoteDirs.push(`'${remoteBase}/cargo-target'`);
    else remoteDirs.push(`'${winTargetCacheRoot}'`);
    execFileSync(
      "ssh",
      [winHost, `powershell -NoProfile -Command "New-Item -ItemType Directory -Force -Path ${remoteDirs.join(",")} | Out-Null"`],
      { stdio: "inherit" },
    );

    timings.win_upload = timedStep("win_upload", () => {
      execFileSync("scp", [tarPath, `${winHost}:${remoteBase}/src.tar`], { stdio: "inherit" });
      if (!cratesThere && cacheTar && existsSync(cacheTar)) {
        execFileSync("scp", [cacheTar, `${winHost}:${remoteBase}/cargo-cache.tar`], { stdio: "inherit" });
      }
      if (prevLocalFile) {
        execFileSync(
          "ssh",
          [winHost, `powershell -NoProfile -Command "New-Item -ItemType Directory -Force -Path '${remoteBase}/previous/${prevLocalFile.msiName}' | Out-Null"`],
          { stdio: "inherit" },
        );
        execFileSync("scp", [prevLocalFile.fullPath, `${winHost}:${remoteBase}/previous/${prevLocalFile.msiName}/${prevLocalFile.fileName}`], { stdio: "inherit" });
      }
      execFileSync("scp", [scriptPath, `${winHost}:${remoteBase}/build-win.sh`], { stdio: "inherit" });
    }).secs;

    timings.win_build = timedStep(warmOnly ? "win_remote_warm_cache" : "win_remote_build", () =>
      execFileSync("ssh", [winHost, `"${GIT_BASH_WIN}" -l "${remoteBase}/build-win.sh"`], { stdio: "inherit" }),
    ).secs;

    const metricsLocal = join(localTmp, "win-metrics.json");
    try {
      execFileSync("scp", [`${winHost}:${remoteBase}/win-metrics.json`, metricsLocal], { stdio: "inherit" });
      winMetrics = JSON.parse(readFileSync(metricsLocal, "utf8"));
    } catch {
      // Metrics fetch is best-effort if remote script failed early.
    }

    if (!warmOnly) {
      mkdirSync(stageDir, { recursive: true });
      timings.win_fetch_verify = timedStep("win_fetch_and_verify", () => {
        const sumsLocal = join(localTmp, "win-sums.txt");
        execFileSync("scp", [`${winHost}:${remoteBase}/win-sums.txt`, sumsLocal], { stdio: "inherit" });
        execFileSync("scp", [`${winHost}:${remoteBase}/out/*`, `${stageDir}/`], { stdio: "inherit" });

        const sumsText = readFileSync(sumsLocal, "utf8");
        const sums = parseSums(sumsText);
        if (sums.size === 0) throw new Error("win-sums.txt from Sumit-PC is empty or invalid");
        const fetched = readdirSync(stageDir).filter((f) => !IGNORED_META_FILES.has(f));
        for (const name of fetched) {
          if (!sums.has(name)) throw new Error(`unexpected Windows file not in win-sums.txt: ${name}`);
          const got = sha256File(join(stageDir, name));
          if (got !== sums.get(name)) throw new Error(`SHA-256 mismatch after fetching ${name}: got ${got}, expected ${sums.get(name)}`);
        }
        for (const name of sums.keys()) {
          if (!fetched.includes(name)) throw new Error(`missing Windows file listed in win-sums.txt: ${name}`);
        }
        mkdirSync(outDir, { recursive: true });
        for (const name of fetched) copyFileSync(join(stageDir, name), join(outDir, name));
        console.log(`[win] verified ${fetched.length} fetched file(s) against win-sums.txt`);
      }).secs;
    }
    return { winMetrics };
  } finally {
    if (isSafeRemoteBuildDir(remoteBase)) {
      try {
        // Safely unlink any junction before Remove-Item so cached target contents are never touched.
        execFileSync(
          "ssh",
          [
            winHost,
            `powershell -NoProfile -Command "$j='${remoteBase}/src/target/release'; if (Test-Path -LiteralPath $j) { cmd /c rmdir ($j -replace '/','\\\\') 2>$null }; if (Test-Path -LiteralPath '${remoteBase}') { Remove-Item -LiteralPath '${remoteBase}' -Recurse -Force }; if (Test-Path -LiteralPath '${remoteBase}') { exit 1 } else { Write-Output 'CLEANED:${remoteBase}' }"`,
          ],
          { stdio: "inherit" },
        );
      } catch (e) {
        console.error(`WARNING: failed to remove remote build dir ${remoteBase}: ${e.message}`);
      }
    }
    rmSync(localTmp, { recursive: true, force: true });
  }
}

/**
 * Uploads files + SHA256SUMS + files-sha256 to a GitHub DRAFT release.
 * Never passes `--verify-tag` because the draft is created before pushing the tag (Point 3).
 * Refuses to overwrite an already-published release.
 */
export function uploadDraftRelease({ repo, tag, title, notesFile, filesDir, metaDir, target = "", exec = execFileSync }) {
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
  const args = ["release", "create", tag, "--repo", repo, "--draft"];
  if (target) args.push("--target", target);
  args.push("--title", title, "--notes-file", notesFile, ...assets);
  exec("gh", args, { stdio: ["ignore", "pipe", "pipe"] });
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
 * Spec 23 §4a.4 `--dry-run` self-check covering integrity, cert match, `release-files` status,
 * dedicated Cargo home, and `referenced_workflows`.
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

    const treeSha = "c".repeat(40);
    const commitSha = "d".repeat(40);
    const desc = formatReleaseFilesDescription(treeSha, filesSha256);
    const rfMissing = evaluateReleaseFilesStatus({ statusesBySha: {}, candidateShas: [commitSha], targetSha: commitSha, targetTree: treeSha, expectedFilesSha256: filesSha256 });
    const rfOk = evaluateReleaseFilesStatus({
      statusesBySha: { [commitSha]: [{ context: RELEASE_FILES_CONTEXT, state: "success", description: desc }] },
      candidateShas: [commitSha], targetSha: commitSha, targetTree: treeSha, expectedFilesSha256: filesSha256,
    });
    checks.push({
      name: "release-files-status-required",
      ok: !rfMissing.ok && rfOk.ok && desc.length <= 140,
      problems: rfMissing.ok ? ["missing status accepted"] : rfOk.ok ? [] : [rfOk.reason],
    });

    let devCargoRefused = false;
    try { assertDedicatedReleaseCargoHome(join(homedir(), ".cargo")); } catch { devCargoRefused = true; }
    checks.push({
      name: "dev-cargo-home-refused",
      ok: devCargoRefused,
      problems: devCargoRefused ? [] : ["development ~/.cargo was accepted"],
    });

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
    const repoDir = o.repo || process.cwd();
    const res = runPreflight({
      repoDir,
      commit: o.commit || "HEAD",
    });
    for (const p of res.problems) console.error(`ERROR: ${p}`);
    if (!res.ok) return 1;
    if (o["win-host"]) runRemoteWindowsPreflight(repoDir, o["win-host"]);
    console.log(`release-build preflight: OK (commit=${res.commit})`);
    return 0;
  }
  if (cmd === "target-cache-key") {
    if (!o.variant || !o.features || !o.lock || !o["cargo-toml"]) {
      console.error("usage: release-build.mjs target-cache-key --variant prod|dev --features <list> --lock <Cargo.lock> --cargo-toml <Cargo.toml> [--config <.cargo/config.toml>]");
      return 2;
    }
    const rustcVersion = execFileSync("rustc", ["-vV"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
    const configPath = o.config || "";
    const cargoConfig = configPath && existsSync(configPath) ? readFileSync(configPath, "utf8") : "";
    const key = computeTargetCacheKey({
      cargoLock: readFileSync(o.lock, "utf8"),
      rustcVersion,
      cargoConfig,
      cargoToml: readFileSync(o["cargo-toml"], "utf8"),
      features: o.features,
      variant: o.variant,
    });
    console.log(key);
    return 0;
  }
  if (cmd === "write-cache-marker") {
    if (!o.dir || !o.key || !o.variant) {
      console.error("usage: release-build.mjs write-cache-marker --dir <dir> --key <name> --variant prod|dev");
      return 2;
    }
    writeTargetCacheMarker(o.dir, { key: o.key, variant: o.variant });
    return 0;
  }
  if (cmd === "prune-target-cache") {
    if (!o["cache-root"] || !o.variant) {
      console.error("usage: release-build.mjs prune-target-cache --cache-root <dir> --variant prod|dev [--keep 2] [--active <name>]");
      return 2;
    }
    const keep = o.keep !== undefined ? Number(o.keep) : TARGET_CACHE_KEEP;
    const res = pruneTargetCacheDirs(o["cache-root"], o.variant, { keep, activeName: o.active || "" });
    console.log(`target-cache prune: kept=${res.kept.length} pruned=${res.pruned.length}`);
    return 0;
  }
  if (cmd === "record-device-round") {
    for (const req of ["repo", "commit", "results"]) {
      if (!o[req]) {
        console.error(`missing --${req}`);
        return 2;
      }
    }
    const res = recordDeviceRoundStatus({
      repo: o.repo,
      commit: o.commit,
      treeSha: o.tree || "",
      results: String(o.results).split(",").map((s) => s.trim()).filter(Boolean),
      targetUrl: o.url || "",
      dryRun: Boolean(o["dry-run"]),
      repoDir: o["repo-dir"] || process.cwd(),
    });
    console.log(`release-build record-device-round: OK (${res.context} ${res.state} on ${res.commit}: ${res.description})`);
    return 0;
  }
  if (cmd === "check-pre-tag") {
    for (const req of ["repo", "commit", "platforms"]) {
      if (!o[req]) {
        console.error(`missing --${req}`);
        return 2;
      }
    }
    const res = checkPreTagDeviceRound({
      repo: o.repo,
      commit: o.commit,
      platforms: String(o.platforms).split(/[\s,]+/).filter(Boolean),
      repoDir: o["repo-dir"] || process.cwd(),
    });
    if (!res.ok) {
      console.error(`ERROR: ${res.reason}`);
      return 1;
    }
    console.log(`release-build check-pre-tag: OK (${res.sha}: ${res.description})`);
    return 0;
  }
  if (cmd === "warm-cache") {
    const repoDir = o.repo_dir || o["repo-dir"] || process.cwd();
    const platform = o.platform || "windows";
    const variant = o.variant || "prod";
    const commit = o.commit || "HEAD";
    const winHost = o["win-host"] || "win-test";
    const macCargoHome = o["cargo-home"] || DEFAULT_MAC_CARGO_HOME;
    const winCargoHome = o["win-cargo-home"] || DEFAULT_WIN_CARGO_HOME;
    const winTargetCacheRoot = o["win-target-cache"] || DEFAULT_WIN_TARGET_CACHE_ROOT;
    const splitCargoBuild = !o["combined-cargo-build"];
    if (platform !== "windows" || !["prod", "dev"].includes(variant)) {
      console.error("usage: release-build.mjs warm-cache --platform windows --variant prod|dev [--commit <sha>] [--win-host win-test]");
      return 2;
    }
    const pf = runPreflight({ repoDir, commit });
    if (!pf.ok) {
      for (const p of pf.problems) console.error(`ERROR: ${p}`);
      return 1;
    }
    runRemoteWindowsPreflight(repoDir, winHost);
    const totalStart = Date.now();
    const timings = {};
    const stops = [];
    let winMetrics = null;
    const fetchTmp = mkdtempSync(join(tmpdir(), "ks-cargo-warm-"));
    try {
      const { cacheTar } = prepareMacCargoCache({
        repoDir,
        commit: pf.commit,
        platform: "windows",
        macCargoHome,
        tempRoot: fetchTmp,
        timings,
      });
      ({ winMetrics } = runRemoteWindowsBuild({
        repoDir,
        version: "0.0.0",
        commit: pf.commit,
        variant,
        winHost,
        winCargoHome,
        winTargetCacheRoot,
        useTargetCache: true,
        splitCargoBuild,
        warmOnly: true,
        cacheTar,
        repo: o.repo || "kslabs-apps/karya-code",
        outDir: fetchTmp,
        timings,
      }));
    } catch (e) {
      stops.push({ step: "warm-cache", reason: String(e?.message || e).slice(0, 200) });
      throw e;
    } finally {
      rmSync(fetchTmp, { recursive: true, force: true });
      const totalSecs = ((Date.now() - totalStart) / 1000).toFixed(1);
      console.log(`release-build metrics: ${formatReleaseMetrics({
        version: "0.0.0",
        variant,
        platform,
        commit: pf.commit,
        targetCache: winMetrics?.targetCache ?? { enabled: true, hit: null, key: null },
        steps: { ...timings, ...(winMetrics?.steps ? { win: winMetrics.steps } : {}) },
        sizes: winMetrics?.sizes ?? {},
        stops,
        totalSeconds: Number(totalSecs),
      })}`);
    }
    console.log(`release-build warm-cache: OK (commit=${pf.commit}, variant=${variant})`);
    return 0;
  }
  if (cmd === "build") {
    const repoDir = o.repo_dir || o["repo-dir"] || process.cwd();
    const repo = o.repo || "kslabs-apps/karya-code";
    const version = o.version;
    const commit = o.commit || "HEAD";
    const platform = o.platform || "all";
    const variant = o.variant || "prod";
    const winHost = o["win-host"] || "win-test";
    const macCargoHome = o["cargo-home"] || DEFAULT_MAC_CARGO_HOME;
    const winCargoHome = o["win-cargo-home"] || DEFAULT_WIN_CARGO_HOME;
    const winTargetCacheRoot = o["win-target-cache"] || DEFAULT_WIN_TARGET_CACHE_ROOT;
    const useTargetCache = !o["no-target-cache"];
    const splitCargoBuild = !o["combined-cargo-build"];

    if (!/^\d+\.\d+\.\d+$/.test(version ?? "") || !["macos", "windows", "all"].includes(platform) || !["prod", "dev"].includes(variant)) {
      console.error("usage: release-build.mjs build --version <X.Y.Z> --commit <sha> --platform macos|windows|all --variant prod|dev [--no-target-cache] [--combined-cargo-build]");
      return 2;
    }
    const pf = runPreflight({ repoDir, commit });
    if (!pf.ok) {
      for (const p of pf.problems) console.error(`ERROR: ${p}`);
      return 1;
    }
    if (platform === "windows" || platform === "all") {
      runRemoteWindowsPreflight(repoDir, winHost);
    }
    if (variant === "prod" && (platform === "macos" || platform === "all")) {
      preflightMacSigningCert({
        keychainName: o.keychain || "ks-release",
        refApp: o["ref-app"] || "/Applications/Karya Code.app",
      });
    }

    const paths = defaultBuildPaths(version, variant, pf.commit, tmpdir(), o.work || null);
    assertEmptyOrNewDir(paths.outDir);
    assertEmptyOrNewDir(paths.metaDir);
    console.log(`release-build paths: work=${paths.workRoot} out=${paths.outDir} meta=${paths.metaDir}`);

    const totalStart = Date.now();
    const timings = {};
    const stops = [];
    let winMetrics = null;
    const fetchTmp = mkdtempSync(join(tmpdir(), "ks-cargo-fetch-"));
    try {
      const { cacheTar } = prepareMacCargoCache({
        repoDir,
        commit: pf.commit,
        platform,
        macCargoHome,
        tempRoot: fetchTmp,
        timings,
      });

      if (platform === "macos" || platform === "all") {
        runLocalMacBuild({
          repoDir,
          version,
          commit: pf.commit,
          variant,
          workRoot: join(paths.workRoot, "mac"),
          cargoHome: macCargoHome,
          splitCargoBuild,
          keychainName: o.keychain || "ks-release",
          refApp: o["ref-app"] || "/Applications/Karya Code.app",
          repo,
          outDir: paths.outDir,
          timings,
        });
      }
      if (platform === "windows" || platform === "all") {
        ({ winMetrics } = runRemoteWindowsBuild({
          repoDir,
          version,
          commit: pf.commit,
          variant,
          winHost,
          winCargoHome,
          winTargetCacheRoot,
          useTargetCache,
          splitCargoBuild,
          cacheTar,
          repo,
          outDir: paths.outDir,
          timings,
        }));
      }
    } catch (e) {
      stops.push({ step: "build", reason: String(e?.message || e).slice(0, 200) });
      const failSecs = ((Date.now() - totalStart) / 1000).toFixed(1);
      console.log(`release-build metrics: ${formatReleaseMetrics({
        version,
        variant,
        platform,
        commit: pf.commit,
        targetCache: winMetrics?.targetCache ?? { enabled: useTargetCache, hit: null, key: null },
        steps: { ...timings, ...(winMetrics?.steps ? { win: winMetrics.steps } : {}) },
        sizes: winMetrics?.sizes ?? {},
        stops,
        totalSeconds: Number(failSecs),
      })}`);
      throw e;
    } finally {
      rmSync(fetchTmp, { recursive: true, force: true });
    }

    const sums = writeChecksums(paths.outDir, paths.metaDir);
    const tree = execFileSync("git", ["-C", repoDir, "rev-parse", `${pf.commit}^{tree}`], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim().toLowerCase();
    const outFiles = readdirSync(paths.outDir).filter((f) => !IGNORED_META_FILES.has(f)).sort();
    const sizes = { ...(winMetrics?.sizes ?? {}) };
    for (const f of outFiles) {
      sizes[f] = statSync(join(paths.outDir, f)).size;
    }
    const buildMeta = {
      app: "karya-code",
      version,
      variant,
      commit: pf.commit,
      tree,
      filesSha256: sums.filesSha256,
      files: outFiles,
    };
    writeFileSync(join(paths.metaDir, "build-meta.json"), `${JSON.stringify(buildMeta, null, 2)}\n`, "utf8");
    const totalSecs = ((Date.now() - totalStart) / 1000).toFixed(1);
    console.log(`release-build timings: ${JSON.stringify({ ...timings, total: Number(totalSecs) })}`);
    console.log(`release-build metrics: ${formatReleaseMetrics({
      version,
      variant,
      platform,
      commit: pf.commit,
      targetCache: winMetrics?.targetCache ?? { enabled: useTargetCache && platform !== "macos", hit: null, key: null },
      steps: { ...timings, ...(winMetrics?.steps ? { win: winMetrics.steps } : {}) },
      sizes,
      stops,
      totalSeconds: Number(totalSecs),
    })}`);
    console.log(`release-build complete: out=${paths.outDir} meta=${paths.metaDir} files-sha256=${sums.filesSha256} total=${totalSecs}s`);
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
  if (cmd === "record-status") {
    for (const req of ["repo", "commit", "files", "meta"]) {
      if (!o[req]) {
        console.error(`missing --${req}`);
        return 2;
      }
    }
    const res = recordReleaseFilesStatus({
      repo: o.repo,
      commit: o.commit,
      filesDir: o.files,
      metaDir: o.meta,
      repoDir: o["repo-dir"] || process.cwd(),
    });
    console.log(`release-build record-status: OK (${RELEASE_FILES_CONTEXT} on ${res.commit}: ${res.description})`);
    return 0;
  }
  if (cmd === "verify-draft") {
    if (!o.tag || !o.files) {
      console.error("usage: release-build.mjs verify-draft --tag <tag> --platform <mac|windows|all> --files <dir> [--variant prod|dev] [--repo <owner/repo>] [--sha <sha>] [--repo-dir <dir>]");
      return 2;
    }
    const res = verifyDraftDir({
      tag: o.tag,
      platform: o.platform || "all",
      variant: o.variant || "prod",
      filesDir: o.files,
      expectedFilesSha256: o["expected-files-sha256"] || "",
      repo: o.repo || "",
      sha: o.sha || "",
      repoDir: o["repo-dir"] || process.cwd(),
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
      target: o.target || "",
    });
    console.log(`release-build upload-draft: OK (${res.repo} ${res.tag}, ${res.assetCount} assets)`);
    return 0;
  }
  if (cmd === "verify-cargo-cache") {
    if (!o["cargo-home"] || !o.lock) {
      console.error("usage: release-build.mjs verify-cargo-cache --cargo-home <dir> --lock <Cargo.lock> [--prune-stale]");
      return 2;
    }
    const res = verifyCargoCrateCache(o["cargo-home"], readFileSync(o.lock, "utf8"), {
      pruneStale: Boolean(o["prune-stale"]),
    });
    for (const p of res.problems) console.error(`ERROR: ${p}`);
    if (res.ok) console.log(`release-build verify-cargo-cache: OK (${res.verifiedCount} verified, ${res.prunedCount} pruned)`);
    return res.ok ? 0 : 1;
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
      cargoHome: o["cargo-home"] || null,
    });
    console.log(JSON.stringify(plan, null, 2));
    return 0;
  }
  console.error("usage: release-build.mjs <preflight|build|checksums|record-status|verify-draft|upload-draft|verify-cargo-cache|verify-cert|check-workflows|plan|dry-run>");
  return 2;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exit(await main(process.argv.slice(2)));
}
