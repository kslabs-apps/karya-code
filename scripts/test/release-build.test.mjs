import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import {
  buildPlan,
  checkReferencedWorkflows,
  expectedPrimaryFiles,
  extractFilesSha256FromStatuses,
  isolatedBuildEnv,
  MIN_FREE_DISK_BYTES,
  runDryRunSelfCheck,
  runPreflight,
  verifyDraftDir,
  verifyMacCertMatch,
  verifyOwnBuildFiles,
  writeChecksums,
} from "../release-build.mjs";

const root = fileURLToPath(new URL("../..", import.meta.url));
const withTemp = (fn) => {
  const dir = mkdtempSync(join(tmpdir(), "karya-rb-test-"));
  try { return fn(dir); } finally { rmSync(dir, { recursive: true, force: true }); }
};

test("preflight refuses dirty tree, unpushed commit, battery power, and < 20 GB free", () => {
  const base = {
    repoDir: root,
    commit: "a".repeat(40),
    isDirty: false,
    isPushed: true,
    isOnAcPower: true,
    freeDiskBytes: MIN_FREE_DISK_BYTES,
  };
  assert.equal(runPreflight(base).ok, true);
  assert.match(runPreflight({ ...base, isDirty: true }).problems.join(" "), /dirty/);
  assert.match(runPreflight({ ...base, isPushed: false }).problems.join(" "), /not pushed/);
  assert.match(runPreflight({ ...base, isOnAcPower: false }).problems.join(" "), /battery/);
  assert.match(runPreflight({ ...base, freeDiskBytes: MIN_FREE_DISK_BYTES - 1 }).problems.join(" "), /free disk/);
});

test("checksums and verifyOwnBuildFiles pass valid bundles and catch tampered, missing, extra, and digest mismatches", () => {
  withTemp((dir) => {
    const files = join(dir, "files");
    const meta = join(dir, "meta");
    mkdirSync(files, { recursive: true });
    writeFileSync(join(files, "ks-code-v1.6.0-macos-arm64.dmg"), "dmg-ok");
    writeFileSync(join(files, "ks-code-v1.6.0-windows-x64.msi"), "msi-ok");

    const { sumsText, filesSha256 } = writeChecksums(files, meta);
    const req = expectedPrimaryFiles("v1.6.0", "all");
    assert.deepEqual(verifyOwnBuildFiles(files, sumsText, filesSha256, req), []);

    writeFileSync(join(files, "ks-code-v1.6.0-macos-arm64.dmg"), "dmg-bad");
    assert.match(verifyOwnBuildFiles(files, sumsText, filesSha256, req).join(" "), /tampered file/);
    writeFileSync(join(files, "ks-code-v1.6.0-macos-arm64.dmg"), "dmg-ok");

    unlinkSync(join(files, "ks-code-v1.6.0-windows-x64.msi"));
    assert.match(verifyOwnBuildFiles(files, sumsText, filesSha256, req).join(" "), /missing file/);
    writeFileSync(join(files, "ks-code-v1.6.0-windows-x64.msi"), "msi-ok");

    writeFileSync(join(files, "extra.zip"), "sneaky");
    assert.match(verifyOwnBuildFiles(files, sumsText, filesSha256, req).join(" "), /unexpected file/);
    unlinkSync(join(files, "extra.zip"));

    assert.match(verifyOwnBuildFiles(files, sumsText, "f".repeat(64), req).join(" "), /files-sha256 mismatch/);
    assert.match(verifyOwnBuildFiles(files, sumsText, filesSha256, ["ks-code-v1.6.0-linux.appimage"]).join(" "), /missing required release file/);
  });
});

test("verifyDraftDir checks SHA256SUMS, files-sha256, and device-round commit status pin", () => {
  withTemp((dir) => {
    writeFileSync(join(dir, "ks-code-v1.6.0-macos-arm64.dmg"), "dmg-1");
    writeFileSync(join(dir, "ks-code-v1.6.0-windows-x64.msi"), "msi-1");
    const { filesSha256 } = writeChecksums(dir, dir);

    const statusOk = () => JSON.stringify([{ context: "device-round", description: `mac=pass windows=pass files-sha256=${filesSha256}` }]);
    const statusBad = () => JSON.stringify([{ context: "device-round", description: `mac=pass windows=pass files-sha256=${"0".repeat(64)}` }]);
    assert.equal(extractFilesSha256FromStatuses(JSON.parse(statusOk())), filesSha256);

    assert.equal(verifyDraftDir({ tag: "v1.6.0", platform: "all", filesDir: dir, repo: "kslabs-apps/karya-code", sha: "a".repeat(40), exec: statusOk }).ok, true);
    const bad = verifyDraftDir({ tag: "v1.6.0", platform: "all", filesDir: dir, repo: "kslabs-apps/karya-code", sha: "a".repeat(40), exec: statusBad });
    assert.equal(bad.ok, false);
    assert.match(bad.problems.join(" "), /device-round status files-sha256/);
  });
});

test("verifyMacCertMatch enforces exact SHA-256 identity match before signing", () => {
  assert.equal(verifyMacCertMatch({ keychainCertSha256: "AA:BB:" + "cc:".repeat(30), installedAppCertSha256: "aabb" + "cc".repeat(30) }).ok, true);
  const bad = verifyMacCertMatch({ keychainCertSha256: "1".repeat(64), installedAppCertSha256: "2".repeat(64) });
  assert.equal(bad.ok, false);
  assert.match(bad.problem, /mismatch/);
});

test("checkReferencedWorkflows rejects mixed SHAs and accepts a single commit SHA", () => {
  const a = "a".repeat(40);
  const b = "b".repeat(40);
  assert.equal(checkReferencedWorkflows({
    referenced_workflows: [
      { path: "kslabs-apps/ks-core/.github/workflows/tauri-app-release-check.yml@release", sha: a },
      { path: "kslabs-apps/ks-core/.github/workflows/release-proofs.yml@release", sha: a },
    ],
  }, a).ok, true);
  const bad = checkReferencedWorkflows({
    referenced_workflows: [
      { path: "kslabs-apps/ks-core/.github/workflows/tauri-app-release-check.yml@release", sha: a },
      { path: "kslabs-apps/ks-core/.github/workflows/release-proofs.yml@release", sha: b },
    ],
  });
  assert.equal(bad.ok, false);
  assert.match(bad.problems.join(" "), /multiple commit SHAs/);
});

test("buildPlan uses D45 isolated caches, --locked, cert check after compile, and full Git Bash path on Windows", () => {
  const iso = isolatedBuildEnv("/tmp/ks-d45");
  assert.equal(iso.env.CARGO_TARGET_DIR, join(iso.targetDir));
  assert.equal(iso.env.CARGO_HOME, join(iso.cargoHome));
  assert.equal(iso.env.RUSTC_WRAPPER, "");

  const mac = buildPlan({ version: "1.6.0", commit: "a".repeat(40), os: "macos", variant: "prod", workRoot: "/tmp/ks-d45" });
  const names = mac.steps.map((s) => s.name);
  assert.ok(names.indexOf("cargo-build-extensions") < names.indexOf("verify-mac-cert-match"));
  assert.ok(names.indexOf("verify-mac-cert-match") < names.indexOf("sign-app"));
  assert.ok(mac.steps.find((s) => s.name === "cargo-build-app").cmd.includes("--locked"));

  const win = buildPlan({ version: "1.6.0", commit: "a".repeat(40), os: "windows", variant: "prod", workRoot: "/tmp/ks-d45" });
  assert.equal(win.steps.find((s) => s.name === "make-msi").cmd[0], "C:\\Program Files\\Git\\bin\\bash.exe");
});

test("release-build dry-run CLI passes all 7 self-checks", () => {
  const res = runDryRunSelfCheck();
  assert.equal(res.ok, true);
  assert.equal(res.checks.length, 7);
  const cli = spawnSync(process.execPath, [join(root, "scripts/release-build.mjs"), "dry-run"], { encoding: "utf8" });
  assert.equal(cli.status, 0, cli.stderr);
  assert.match(cli.stdout, /release-build dry-run: OK\./);
});

test("windows-build-setup.ps1 checks all required tools with full Git Bash path and never touches Defender", () => {
  const ps1 = readFileSync(join(root, "scripts/windows-build-setup.ps1"), "utf8");
  for (const needle of [
    "C:\\Program Files\\Git\\bin\\bash.exe",
    "WiX Toolset v3.14",
    "C:\\msys64\\usr\\bin\\bash.exe",
    "ANDROID_HOME",
    "JAVA_HOME",
    "Temurin",
    "AllowDevelopmentWithoutDevLicense",
    "powercfg",
  ]) {
    assert.ok(ps1.includes(needle), `windows-build-setup.ps1 must check ${needle}`);
  }
  assert.ok(!/Add-MpPreference|Set-MpPreference|MpComputerStatus/i.test(ps1), "never touch Windows Defender");
});
