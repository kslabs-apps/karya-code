import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import {
  assertDedicatedReleaseCargoHome,
  assertEmptyOrNewDir,
  buildPlan,
  buildWindowsRemoteScript,
  remoteHasCargoCache,
  cargoBuildAllArgs,
  cargoBuildFeatures,
  checkPowerStatus,
  checkPreTagDeviceRound,
  checkReferencedWorkflows,
  computeTargetCacheKey,
  DEFAULT_WIN_TARGET_CACHE_ROOT,
  defaultBuildPaths,
  DEVICE_ROUND_CONTEXT,
  evaluateReleaseFilesStatus,
  expectedPrimaryFiles,
  extractReleaseProfiles,
  formatDeviceRoundDescription,
  formatReleaseFilesDescription,
  formatReleaseMetrics,
  isSafeRemoteBuildDir,
  isolatedBuildEnv,
  MIN_BATTERY_PERCENT,
  MIN_FREE_DISK_BYTES,
  parseCargoLockChecksums,
  parseCodesigningIdentities,
  parseKeychainList,
  parseReleaseFilesDescription,
  preflightMacSigningCert,
  pruneTargetCacheDirs,
  recordDeviceRoundStatus,
  RELEASE_FILES_CONTEXT,
  resolveKeychainPath,
  resolveKeychainSigningIdentity,
  runDryRunSelfCheck,
  runPreflight,
  TARGET_CACHE_MARKER,
  uploadDraftRelease,
  verifyCargoCrateCache,
  verifyDraftDir,
  verifyMacCertMatch,
  verifyOwnBuildFiles,
  withReleaseVerifyTool,
  withSigningKeychain,
  WORKSPACE_CRATES,
  writeChecksums,
  writeTargetCacheMarker,
} from "../release-build.mjs";
import { extractTreeSha, hasExactPlatformPass } from "../../node_modules/ks-utility/typescript/tools/check-release-proofs.mjs";

const root = fileURLToPath(new URL("../..", import.meta.url));
const withTemp = (fn) => {
  const dir = mkdtempSync(join(tmpdir(), "karya-rb-test-"));
  try { return fn(dir); } finally { rmSync(dir, { recursive: true, force: true }); }
};

test("preflight refuses dirty tree, unpushed commit, low/unreadable battery, and < 20 GB free; allows battery >= 50%", () => {
  const base = {
    repoDir: root,
    commit: "a".repeat(40),
    isDirty: false,
    isPushed: true,
    powerStatus: { onAc: true, batteryPercent: 100 },
    freeDiskBytes: MIN_FREE_DISK_BYTES,
  };
  assert.equal(MIN_BATTERY_PERCENT, 50);
  assert.equal(runPreflight(base).ok, true);
  assert.match(runPreflight({ ...base, isDirty: true }).problems.join(" "), /dirty/);
  assert.match(runPreflight({ ...base, isPushed: false }).problems.join(" "), /not pushed/);
  assert.match(runPreflight({ ...base, freeDiskBytes: MIN_FREE_DISK_BYTES - 1 }).problems.join(" "), /free disk/);

  // 2026-12-25 06:32 battery rule
  const batt50 = runPreflight({ ...base, powerStatus: { onAc: false, batteryPercent: 50 } });
  assert.equal(batt50.ok, true);
  assert.match(batt50.notices.join(" "), /50%/);
  assert.equal(runPreflight({ ...base, powerStatus: { onAc: false, batteryPercent: 49 } }).ok, false);
  assert.match(runPreflight({ ...base, powerStatus: { onAc: false, batteryPercent: 49 } }).problems.join(" "), /49%/);
  assert.equal(checkPowerStatus({ onAc: false, batteryPercent: null }).ok, false);
  assert.match(runPreflight({ ...base, powerStatus: { onAc: false, batteryPercent: null } }).problems.join(" "), /could not be read/);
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
    assert.deepEqual(expectedPrimaryFiles("v1.6.0", "all", "dev"), [
      "ks-code-dev-1.6.0-macos-arm64.dmg",
      "ks-code-dev-1.6.0-windows-x64.msi",
    ]);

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

test("Point 1: parseCodesigningIdentities extracts SHA-1 and buildPlan uses resolved SHA-1 (never CN)", () => {
  const sample = `
  1) 0123456789ABCDEF0123456789ABCDEF01234567 "KS Suite Mac Signing"
     1 valid identities found
`;
  assert.deepEqual(parseCodesigningIdentities(sample), [
    { sha1: "0123456789abcdef0123456789abcdef01234567", name: "KS Suite Mac Signing" },
  ]);

  const mac = buildPlan({ version: "1.6.0", commit: "a".repeat(40), os: "macos", variant: "prod", workRoot: "/tmp/ks-d45" });
  const signStep = mac.steps.find((s) => s.name === "sign-app");
  const verifyStep = mac.steps.find((s) => s.name === "verify-signed");
  const packStep = mac.steps.find((s) => s.name === "pack-extensions");
  assert.equal(signStep.cmd.at(-1), "<resolved-sha1>");
  assert.equal(verifyStep.cmd.at(-1), "<resolved-sha1>");
  assert.equal(packStep.cmd.at(-1), "<resolved-sha1>");
  assert.ok(!JSON.stringify(mac.steps).includes("KS Suite Mac Signing"));
});

test("Point 2: withSigningKeychain restores search list and locks keychain on success, retry, and failure", () => {
  withTemp((dir) => {
    const kcFile = join(dir, "ks-release.keychain-db");
    writeFileSync(kcFile, "stub");
    assert.deepEqual(parseKeychainList('    "/Users/a/login.keychain-db"\n    "/Users/a/extra.keychain-db"\n'), [
      "/Users/a/login.keychain-db",
      "/Users/a/extra.keychain-db",
    ]);

    const calls = [];
    const fakeExec = (cmd, args) => {
      calls.push([cmd, ...args]);
      if (args[0] === "list-keychains" && !args.includes("-s")) {
        return '    "/Users/a/login.keychain-db"\n';
      }
      return "";
    };
    const out = withSigningKeychain(kcFile, (p) => {
      assert.equal(p, kcFile);
      return "signed-ok";
    }, { exec: fakeExec, unlock: (p) => calls.push(["unlock", p]) });
    assert.equal(out, "signed-ok");
    assert.deepEqual(calls.slice(1), [
      ["security", "list-keychains", "-d", "user", "-s", kcFile, "/Users/a/login.keychain-db"],
      ["unlock", kcFile],
      ["security", "list-keychains", "-d", "user", "-s", "/Users/a/login.keychain-db"],
      ["security", "lock-keychain", kcFile],
    ]);

    // Correction 4: retries unlock up to 3 times (passes on attempt 3)
    let attempts = 0;
    const retryOut = withSigningKeychain(kcFile, () => "ok-on-3", {
      exec: fakeExec,
      unlock: () => {
        attempts++;
        if (attempts < 3) throw new Error(`wrong pw ${attempts}`);
      },
    });
    assert.equal(retryOut, "ok-on-3");
    assert.equal(attempts, 3);

    // Fails after 3 failed attempts and still restores search list & locks
    const failUnlockCalls = [];
    const failUnlockExec = (cmd, args) => {
      failUnlockCalls.push([cmd, ...args]);
      if (args[0] === "list-keychains" && !args.includes("-s")) return '    "/Users/a/login.keychain-db"\n';
      return "";
    };
    let badAttempts = 0;
    assert.throws(() => withSigningKeychain(kcFile, () => "never", {
      exec: failUnlockExec,
      unlock: () => { badAttempts++; throw new Error("bad-pw"); },
    }), /bad-pw/);
    assert.equal(badAttempts, 3);
    assert.deepEqual(failUnlockCalls.slice(-2), [
      ["security", "list-keychains", "-d", "user", "-s", "/Users/a/login.keychain-db"],
      ["security", "lock-keychain", kcFile],
    ]);

    const failCalls = [];
    const failExec = (cmd, args) => {
      failCalls.push([cmd, ...args]);
      if (args[0] === "list-keychains" && !args.includes("-s")) return '    "/Users/a/login.keychain-db"\n';
      return "";
    };
    assert.throws(() => withSigningKeychain(kcFile, () => { throw new Error("boom"); }, {
      exec: failExec,
      unlock: (p) => failCalls.push(["unlock", p]),
    }), /boom/);
    assert.deepEqual(failCalls.slice(-2), [
      ["security", "list-keychains", "-d", "user", "-s", "/Users/a/login.keychain-db"],
      ["security", "lock-keychain", kcFile],
    ]);

    // Correction 4: preflightMacSigningCert fails early on missing keychain
    assert.throws(() => preflightMacSigningCert({ keychainName: join(dir, "missing.keychain-db"), refApp: dir }), /not found/);
  });
});

test("Point 2 (06:30): setup-release-keychain.sh decrypts .password.enc via /usr/bin/openssl pipe and passes secrets only to security -i", () => {
  const sh = readFileSync(join(root, "scripts/mac/setup-release-keychain.sh"), "utf8");
  assert.ok(sh.includes("OPENSSL=/usr/bin/openssl"));
  assert.ok(sh.includes('enc -d -aes-256-cbc -pbkdf2 -pass stdin -in "$PW_ENC"'));
  assert.ok(sh.includes("security -i"));
  assert.ok(sh.includes("-T /usr/bin/codesign"));
  assert.ok(sh.includes("set-key-partition-list -S apple-tool:,apple:,codesign: -s"));
  assert.ok(sh.includes("-p codeSign"));
  assert.ok(sh.includes("stty -echo < /dev/tty"));
  assert.ok(/backup passphrase/i.test(sh));
  assert.ok(!/security (?:create-keychain|unlock-keychain|import)[^\n]*\$/.test(sh), "must not pass secrets as CLI args to security");
  assert.ok(!sh.includes("--passphrase"), "never accept passphrase as CLI flag");
});

test("Point 3: uploadDraftRelease omits --verify-tag and refuses published releases", () => {
  withTemp((dir) => {
    const files = join(dir, "files");
    const meta = join(dir, "meta");
    mkdirSync(files, { recursive: true });
    writeFileSync(join(files, "ks-code-v1.6.0-macos-arm64.dmg"), "dmg");
    writeChecksums(files, meta);
    const notes = join(dir, "notes.md");
    writeFileSync(notes, "release notes\n");

    const calls = [];
    const fakeExec = (cmd, args) => {
      calls.push([cmd, ...args]);
      if (args[0] === "release" && args[1] === "view") throw new Error("not found");
      return "";
    };
    uploadDraftRelease({ repo: "kslabs-apps/karya-code", tag: "v1.6.0", title: "Karya Code 1.6.0", notesFile: notes, filesDir: files, metaDir: meta, exec: fakeExec });
    const createCall = calls.find((c) => c[1] === "release" && c[2] === "create");
    assert.ok(createCall, "must invoke gh release create");
    assert.ok(createCall.includes("--draft"));
    assert.ok(!createCall.includes("--verify-tag"), "must NOT pass --verify-tag before tag exists");

    const publishedExec = (_cmd, args) => (args[1] === "view" ? "false\n" : "");
    assert.throws(() => uploadDraftRelease({
      repo: "kslabs-apps/karya-code", tag: "v1.6.0", title: "Karya Code 1.6.0", notesFile: notes, filesDir: files, metaDir: meta, exec: publishedExec,
    }), /already published/);
  });
});

test("Point 4: mandatory release-files status (123 chars) passes same-tree parent and fails when missing/mismatched", () => {
  const tree = "c".repeat(40);
  const filesSha = "d".repeat(64);
  const desc = formatReleaseFilesDescription(tree, filesSha);
  assert.equal(desc.length, 123);
  assert.deepEqual(parseReleaseFilesDescription(desc), { tree, filesSha256: filesSha });
  assert.equal(parseReleaseFilesDescription("tree=short files-sha256=bad"), null);

  const mergeSha = "1".repeat(40);
  const parentSha = "2".repeat(40);

  // Missing status MUST fail.
  const missing = evaluateReleaseFilesStatus({
    statusesBySha: {}, candidateShas: [mergeSha, parentSha], targetSha: mergeSha, targetTree: tree, expectedFilesSha256: filesSha,
  });
  assert.equal(missing.ok, false);
  assert.match(missing.reason, /missing release-files/);

  // Same-tree parent status passes.
  const ok = evaluateReleaseFilesStatus({
    statusesBySha: {
      [parentSha]: [{ context: RELEASE_FILES_CONTEXT, state: "success", description: desc }],
    },
    candidateShas: [mergeSha, parentSha], targetSha: mergeSha, targetTree: tree, expectedFilesSha256: filesSha,
  });
  assert.equal(ok.ok, true);
  assert.equal(ok.sha, parentSha);

  // Wrong tree, wrong digest, or non-success on target all fail.
  assert.equal(evaluateReleaseFilesStatus({
    statusesBySha: { [parentSha]: [{ context: RELEASE_FILES_CONTEXT, state: "success", description: formatReleaseFilesDescription("e".repeat(40), filesSha) }] },
    candidateShas: [mergeSha, parentSha], targetSha: mergeSha, targetTree: tree, expectedFilesSha256: filesSha,
  }).ok, false);
  assert.equal(evaluateReleaseFilesStatus({
    statusesBySha: { [parentSha]: [{ context: RELEASE_FILES_CONTEXT, state: "success", description: formatReleaseFilesDescription(tree, "f".repeat(64)) }] },
    candidateShas: [mergeSha, parentSha], targetSha: mergeSha, targetTree: tree, expectedFilesSha256: filesSha,
  }).ok, false);
  assert.equal(evaluateReleaseFilesStatus({
    statusesBySha: { [mergeSha]: [{ context: RELEASE_FILES_CONTEXT, state: "failure", description: desc }] },
    candidateShas: [mergeSha, parentSha], targetSha: mergeSha, targetTree: tree, expectedFilesSha256: filesSha,
  }).ok, false);

  // verifyDraftDir rejects missing release-files status when repo & sha are passed.
  withTemp((dir) => {
    writeFileSync(join(dir, "ks-code-v1.6.0-macos-arm64.dmg"), "dmg-1");
    writeFileSync(join(dir, "ks-code-v1.6.0-windows-x64.msi"), "msi-1");
    writeChecksums(dir, dir);
    const fakeGitGh = (cmd, args) => {
      if (cmd === "git" && args.includes("rev-parse") && args.at(-1).endsWith("^{tree}")) return `${tree}\n`;
      if (cmd === "git" && args.includes("rev-parse")) return `${mergeSha}\n`;
      if (cmd === "git" && args.includes("rev-list")) return `${mergeSha}\n`;
      if (cmd === "gh") return "[]";
      return "";
    };
    const res = verifyDraftDir({ tag: "v1.6.0", platform: "all", filesDir: dir, repo: "kslabs-apps/karya-code", sha: mergeSha, exec: fakeGitGh });
    assert.equal(res.ok, false);
    assert.match(res.problems.join(" "), /missing release-files/);
  });
});

test("Point 5: defaultBuildPaths includes commit SHA and assertEmptyOrNewDir refuses non-empty dirs", () => {
  const commit = "abcdef1234567890abcdef1234567890abcdef12";
  const paths = defaultBuildPaths("1.6.0", "prod", commit, "/tmp/base");
  assert.ok(paths.workRoot.includes("abcdef123456"));
  assert.ok(paths.outDir.includes("dist-abcdef123456"));
  assert.ok(paths.metaDir.includes("meta-abcdef123456"));

  withTemp((dir) => {
    const empty = join(dir, "empty");
    mkdirSync(empty);
    assert.doesNotThrow(() => assertEmptyOrNewDir(empty));
    assert.doesNotThrow(() => assertEmptyOrNewDir(join(dir, "missing")));
    writeFileSync(join(empty, "old.dmg"), "stale");
    assert.throws(() => assertEmptyOrNewDir(empty), /non-empty/);
  });
});

test("Point 6: isSafeRemoteBuildDir and buildWindowsRemoteScript enforce clean script + checksum verification", () => {
  assert.equal(isSafeRemoteBuildDir("C:/ks-release-build/karya-dev-1.6.0-abcdef123456-1700000000000"), true);
  assert.equal(isSafeRemoteBuildDir("C:/ks-release-build/karya-prod-1.6.0-abcdef123456-1700000000000"), true);
  assert.equal(isSafeRemoteBuildDir("C:/ks-release-build"), false);
  assert.equal(isSafeRemoteBuildDir("C:/Users/kumar"), false);
  assert.equal(isSafeRemoteBuildDir("C:/ks-release-build/../other"), false);

  const script = buildWindowsRemoteScript({
    remoteBase: "C:/ks-release-build/karya-dev-1.6.0-abcdef123456-1700000000000",
    version: "1.6.0",
    variant: "dev",
  });
  assert.ok(!script.includes("\r"), "must use LF line endings");
  for (const needle of ["verify-cargo-cache", "git/checkouts", "registry/src", "make-msi.sh", "pack-archives.mjs", "release-verify.mjs identity", "win-sums.txt", "--report"]) {
    assert.ok(script.includes(needle), `Windows script must contain ${needle}`);
  }
  const syntax = spawnSync("bash", ["-n"], { input: script, encoding: "utf8" });
  assert.equal(syntax.status, 0, `Windows script failed bash -n: ${syntax.stderr}`);
});

test("parseCodesigningIdentities deduplicates Matching and Valid sections by SHA-1", () => {
  const shaA = "83C9742FC84BC3B8CAD0DC52F43DFF65151C33DA";
  const shaB = "1111111111111111111111111111111111111111";
  const singleTrusted = [
    "Policy: Code Signing",
    "  Matching identities",
    `  1) ${shaA} "KS Suite Mac Signing"`,
    "     1 identities found",
    "",
    "  Valid identities only",
    `  1) ${shaA} "KS Suite Mac Signing"`,
    "     1 valid identities found",
  ].join("\n");
  assert.deepEqual(parseCodesigningIdentities(singleTrusted), [
    { sha1: shaA.toLowerCase(), name: "KS Suite Mac Signing" },
  ]);

  const twoDistinct = [
    "  Matching identities",
    `  1) ${shaA} "Cert A"`,
    `  2) ${shaB} "Cert B"`,
    "  Valid identities only",
    `  1) ${shaA} "Cert A"`,
  ].join("\n");
  assert.equal(parseCodesigningIdentities(twoDistinct).length, 2);
});

test("Correction 1 (06:54 & 07:09): run-gui-selftest.sh refuses missing, prod, wrong-commit, missing meta/sums, and mismatched SHA-256 KS_DEV_DMG", () => {
  const scriptPath = join(root, "test-suite/run-gui-selftest.sh");
  const headSha = spawnSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).stdout.trim();
  const shortSha = headSha.slice(0, 12);

  const missing = spawnSync("bash", [scriptPath], { env: { ...process.env, KS_TEST_DEVICE: "mac", KS_DEV_DMG: "" }, encoding: "utf8", cwd: root });
  assert.equal(missing.status, 1);
  assert.match(missing.stderr, /KS_DEV_DMG/);

  withTemp((dir) => {
    const prodDmg = join(dir, "ks-code-v1.6.0-macos-arm64.dmg");
    writeFileSync(prodDmg, "not-a-real-dmg");
    const prodRes = spawnSync("bash", [scriptPath], { env: { ...process.env, KS_TEST_DEVICE: "mac", KS_DEV_DMG: prodDmg }, encoding: "utf8", cwd: root });
    assert.equal(prodRes.status, 1);
    assert.match(prodRes.stderr, /refusing non-DEV/);

    const wrongDmg = join(dir, "dist-000000000000", "ks-code-dev-1.6.0-macos-arm64.dmg");
    mkdirSync(join(dir, "dist-000000000000"), { recursive: true });
    writeFileSync(wrongDmg, "not-a-real-dmg");
    const wrongRes = spawnSync("bash", [scriptPath], { env: { ...process.env, KS_TEST_DEVICE: "mac", KS_DEV_DMG: wrongDmg }, encoding: "utf8", cwd: root });
    assert.equal(wrongRes.status, 1);
    assert.match(wrongRes.stderr, /does not match commit/);

    const distDir = join(dir, `dist-${shortSha}`);
    const metaDir = join(dir, `meta-${shortSha}`);
    const devDmg = join(distDir, "ks-code-dev-1.6.0-macos-arm64.dmg");
    mkdirSync(distDir, { recursive: true });
    writeFileSync(devDmg, "fake-dev-dmg-bytes");

    const noMetaRes = spawnSync("bash", [scriptPath], { env: { ...process.env, KS_TEST_DEVICE: "mac", KS_DEV_DMG: devDmg }, encoding: "utf8", cwd: root });
    assert.equal(noMetaRes.status, 1);
    assert.match(noMetaRes.stderr, /missing build-meta\.json/);

    mkdirSync(metaDir, { recursive: true });
    writeFileSync(join(metaDir, "build-meta.json"), JSON.stringify({ variant: "dev", commit: headSha }));
    const noSumsRes = spawnSync("bash", [scriptPath], { env: { ...process.env, KS_TEST_DEVICE: "mac", KS_DEV_DMG: devDmg }, encoding: "utf8", cwd: root });
    assert.equal(noSumsRes.status, 1);
    assert.match(noSumsRes.stderr, /missing SHA256SUMS/);

    writeFileSync(join(metaDir, "SHA256SUMS"), `${"0".repeat(64)}  ks-code-dev-1.6.0-macos-arm64.dmg\n`);
    const badShaRes = spawnSync("bash", [scriptPath], { env: { ...process.env, KS_TEST_DEVICE: "mac", KS_DEV_DMG: devDmg }, encoding: "utf8", cwd: root });
    assert.equal(badShaRes.status, 1);
    assert.match(badShaRes.stderr, /SHA-256 mismatch/);

    writeFileSync(join(metaDir, "SHA256SUMS"), `${"a".repeat(64)}  other-file.dmg\n`);
    const missingEntryRes = spawnSync("bash", [scriptPath], { env: { ...process.env, KS_TEST_DEVICE: "mac", KS_DEV_DMG: devDmg }, encoding: "utf8", cwd: root });
    assert.equal(missingEntryRes.status, 1);
    assert.match(missingEntryRes.stderr, /missing SHA256SUMS entry/);
  });
});

test("Correction 2 (07:09): preflightMacSigningCert warns on locked-keychain trust check while signing stays strict", () => {
  withTemp((dir) => {
    const kcPath = join(dir, "ks-release.keychain-db");
    const refApp = join(dir, "Karya Code.app");
    writeFileSync(kcPath, "dummy-kc");
    mkdirSync(refApp, { recursive: true });

    const sha1 = "1234567890abcdef1234567890abcdef12345678";
    const sha1Colon = sha1.match(/.{2}/g).join(":").toUpperCase();
    const sha256 = "ab".repeat(32);
    const sha256Colon = sha256.match(/.{2}/g).join(":").toUpperCase();
    const other256Colon = "cd".repeat(32).match(/.{2}/g).join(":").toUpperCase();

    const makeExec = (appShaColon, validOut = "     0 valid identities found\n") => (cmd, args) => {
      if (cmd === "security" && args[0] === "find-identity" && args.includes("-v")) return validOut;
      if (cmd === "security" && args[0] === "find-identity") {
        return `  1) ${sha1.toUpperCase()} "Developer ID Application: Test"\n     1 identities found\n`;
      }
      if (cmd === "security" && args[0] === "find-certificate") {
        return "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
      }
      if (cmd === "codesign") {
        const prefixArg = args.find((a) => a.startsWith("--extract-certificates="));
        writeFileSync(`${prefixArg.split("=")[1]}0`, "der");
        return "";
      }
      if (cmd === "openssl" && args.includes("-sha1")) return `sha1 Fingerprint=${sha1Colon}\n`;
      if (cmd === "openssl" && args.includes("-sha256")) {
        return args.includes("DER")
          ? `sha256 Fingerprint=${appShaColon}\n`
          : `sha256 Fingerprint=${sha256Colon}\n`;
      }
      return "";
    };

    const warnRes = preflightMacSigningCert({ keychainName: kcPath, refApp, exec: makeExec(sha256Colon) });
    assert.equal(warnRes.sha1, sha1);
    assert.equal(warnRes.sha256, sha256);
    assert.equal(warnRes.trusted, false);
    assert.match(warnRes.trustWarning, /hard stop at signing/);

    assert.throws(
      () => resolveKeychainSigningIdentity(kcPath, { requireTrusted: true, exec: makeExec(sha256Colon) }),
      /not trusted for code signing/,
    );

    assert.throws(
      () => preflightMacSigningCert({ keychainName: kcPath, refApp, exec: makeExec(other256Colon) }),
      /mismatch/,
    );
  });
});

test("resolveKeychainPath accepts POSIX and Windows paths without prepending Library/Keychains", () => {
  const winPath = "C:\\Users\\test\\AppData\\Local\\Temp\\ks-release.keychain-db";
  const resolvedWin = resolveKeychainPath(winPath);
  assert.ok(!resolvedWin.includes("Library/Keychains") && !resolvedWin.includes("Library\\Keychains"), resolvedWin);
  assert.ok(resolvedWin.endsWith("ks-release.keychain-db"), resolvedWin);
  const posixPath = "/tmp/ks-release.keychain-db";
  const resolvedPosix = resolveKeychainPath(posixPath);
  assert.ok(!resolvedPosix.includes("Library/Keychains") && !resolvedPosix.includes("Library\\Keychains"), resolvedPosix);
  assert.ok(resolvedPosix.endsWith("ks-release.keychain-db"), resolvedPosix);
  const bare = resolveKeychainPath("ks-release");
  assert.equal(bare, join(homedir(), "Library/Keychains", "ks-release.keychain-db"));
});

test("Point 7: assertDedicatedReleaseCargoHome refuses ~/.cargo and verifyCargoCrateCache checks Cargo.lock SHA-256", () => {
  assert.throws(() => assertDedicatedReleaseCargoHome(join(homedir(), ".cargo")), /development Cargo folder/);
  assert.throws(() => assertDedicatedReleaseCargoHome("C:\\Users\\kumar\\.cargo"), /development Cargo folder/);
  assert.doesNotThrow(() => assertDedicatedReleaseCargoHome("C:/ks-release-cargo-home"));

  withTemp((dir) => {
    const cacheDir = join(dir, "registry", "cache", "index.crates.io-abc");
    mkdirSync(cacheDir, { recursive: true });
    const bytes = Buffer.from("fake-crate-bytes");
    const goodHash = createHash("sha256").update(bytes).digest("hex");
    writeFileSync(join(cacheDir, "foo-1.0.0.crate"), bytes);
    writeFileSync(join(cacheDir, "stale-0.1.0.crate"), "old");

    const lock = `
[[package]]
name = "foo"
version = "1.0.0"
checksum = "${goodHash}"
`;
    assert.equal(parseCargoLockChecksums(lock).get("foo-1.0.0.crate"), goodHash);

    // Without pruneStale, stale crate is reported.
    const strict = verifyCargoCrateCache(dir, lock, { pruneStale: false });
    assert.equal(strict.ok, false);
    assert.match(strict.problems.join(" "), /stale-0.1.0.crate/);

    // With pruneStale, stale crate is removed and valid crate passes.
    const pruned = verifyCargoCrateCache(dir, lock, { pruneStale: true });
    assert.equal(pruned.ok, true);
    assert.equal(pruned.verifiedCount, 1);
    assert.equal(pruned.prunedCount, 1);

    // Tampered crate MUST fail.
    writeFileSync(join(cacheDir, "foo-1.0.0.crate"), "TAMPERED");
    const bad = verifyCargoCrateCache(dir, lock);
    assert.equal(bad.ok, false);
    assert.match(bad.problems.join(" "), /checksum mismatch/);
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

test("buildPlan uses D45 isolated caches, --locked, cert check after compile, and version/identity checks", () => {
  const iso = isolatedBuildEnv("/tmp/ks-d45");
  assert.equal(iso.env.CARGO_TARGET_DIR, join(iso.targetDir));
  assert.equal(iso.env.CARGO_HOME, join(iso.cargoHome));
  assert.equal(iso.env.RUSTC_WRAPPER, "");

  const mac = buildPlan({ version: "1.6.0", commit: "a".repeat(40), os: "macos", variant: "prod", workRoot: "/tmp/ks-d45" });
  const names = mac.steps.map((s) => s.name);
  // Default is split (Spec 43 §2 step 3: combined build unified curve25519-dalek/precomputed-tables into ks-code.exe).
  assert.ok(names.includes("cargo-build-app"));
  assert.ok(names.includes("cargo-build-extensions"));
  assert.ok(names.indexOf("cargo-build-extensions") < names.indexOf("verify-mac-cert-match"));
  assert.ok(names.indexOf("verify-mac-cert-match") < names.indexOf("sign-app"));
  assert.ok(names.indexOf("sign-app") < names.indexOf("check-app-version"));
  assert.ok(names.indexOf("make-dmg") < names.indexOf("verify-dmg-identity"));
  assert.ok(mac.steps.find((s) => s.name === "make-dmg").cmd[3].endsWith(".dmg"));
  assert.ok(mac.steps.find((s) => s.name === "cargo-build-app").cmd.includes("--locked"));

  const combinedMac = buildPlan({ version: "1.6.0", commit: "a".repeat(40), os: "macos", variant: "prod", workRoot: "/tmp/ks-d45", splitCargoBuild: false });
  assert.deepEqual(combinedMac.steps.find((s) => s.name === "cargo-build-all").cmd, ["cargo", ...cargoBuildAllArgs("prod")]);
  assert.ok(!combinedMac.steps.some((s) => s.name === "cargo-build-app"));

  const win = buildPlan({ version: "1.6.0", commit: "a".repeat(40), os: "windows", variant: "prod", workRoot: "/tmp/ks-d45" });
  assert.equal(win.steps.find((s) => s.name === "make-msi").cmd[0], "C:\\Program Files\\Git\\bin\\bash.exe");
  assert.ok(win.steps.some((s) => s.name === "verify-msi-identity"));
  assert.ok(win.steps.some((s) => s.name === "cargo-build-app"));
});

test("release-build dry-run CLI passes all 9 self-checks", () => {
  const res = runDryRunSelfCheck();
  assert.equal(res.ok, true);
  assert.equal(res.checks.length, 9);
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
    "BatteryLifePercent",
    "-ge 50",
  ]) {
    assert.ok(ps1.includes(needle), `windows-build-setup.ps1 must check ${needle}`);
  }
  assert.ok(!/Add-MpPreference|Set-MpPreference|MpComputerStatus/i.test(ps1), "never touch Windows Defender");
});

test("withReleaseVerifyTool runs release-verify outside node_modules and cleans up", () => {
  let capturedTool = null;
  let capturedAppUpdate = null;
  const result = withReleaseVerifyTool(root, (toolPath) => {
    capturedTool = toolPath;
    capturedAppUpdate = join(toolPath, "..", "..", "src", "appUpdate.ts");
    assert.ok(!toolPath.includes("node_modules"), `tool path must be outside node_modules: ${toolPath}`);
    assert.ok(existsSync(toolPath), `copied release-verify.mjs must exist: ${toolPath}`);
    assert.ok(existsSync(capturedAppUpdate), `copied appUpdate.ts must exist: ${capturedAppUpdate}`);
    return "ok";
  });
  assert.equal(result, "ok");
  assert.ok(!existsSync(capturedTool), "temp release-verify copy must be cleaned up");
  assert.ok(!existsSync(capturedAppUpdate), "temp appUpdate.ts copy must be cleaned up");
});

test("Spec 43: target cache key isolates prod/dev and reacts to Cargo.lock, rustc, config, profile, and features", () => {
  const sampleToml = `
[package]
name = "ks-code"
[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
[profile.release.package.ks-code-logs]
opt-level = "s"
[dev-dependencies]
foo = "1"
`;
  const extracted = extractReleaseProfiles(sampleToml);
  assert.ok(extracted.includes("[profile.release]"));
  assert.ok(extracted.includes("[profile.release.package.ks-code-logs]"));
  assert.ok(!extracted.includes("[dev-dependencies]"));

  const base = {
    cargoLock: "lock-v1",
    rustcVersion: "rustc 1.100.0\nhost: x86_64-pc-windows-msvc",
    cargoConfig: "rustflags = [\"-C\", \"target-feature=+crt-static\"]",
    cargoToml: sampleToml,
    features: cargoBuildFeatures("prod"),
    variant: "prod",
  };
  const kProd = computeTargetCacheKey(base);
  assert.match(kProd, /^v1-prod-[0-9a-f]{16}$/);
  assert.equal(computeTargetCacheKey({ ...base }), kProd);
  const kDev = computeTargetCacheKey({ ...base, variant: "dev", features: cargoBuildFeatures("dev") });
  assert.match(kDev, /^v1-dev-[0-9a-f]{16}$/);
  assert.notEqual(kProd, kDev);
  assert.notEqual(computeTargetCacheKey({ ...base, variant: "dev" }), kProd);
  assert.notEqual(computeTargetCacheKey({ ...base, cargoLock: "lock-v2" }), kProd);
  assert.notEqual(computeTargetCacheKey({ ...base, rustcVersion: "rustc 1.101.0" }), kProd);
  assert.notEqual(computeTargetCacheKey({ ...base, cargoConfig: "rustflags = []" }), kProd);
  assert.notEqual(computeTargetCacheKey({ ...base, cargoToml: sampleToml.replace("codegen-units = 1", "codegen-units = 2") }), kProd);
  assert.notEqual(computeTargetCacheKey({ ...base, features: "other" }), kProd);
});

test("Spec 43: pruneTargetCacheDirs keeps 2 newest script-managed dirs per variant and ignores foreign/other-variant dirs", () => {
  withTemp((cacheRoot) => {
    const p1 = `v1-prod-${"1".repeat(16)}`;
    const p2 = `v1-prod-${"2".repeat(16)}`;
    const p3 = `v1-prod-${"3".repeat(16)}`;
    const d1 = `v1-dev-${"a".repeat(16)}`;
    const foreign = `v1-prod-${"f".repeat(16)}`; // no marker!
    const unrelated = "my-custom-folder";

    writeTargetCacheMarker(join(cacheRoot, p1), { key: p1, variant: "prod", now: "2026-12-25T10:00:00.000Z" });
    writeTargetCacheMarker(join(cacheRoot, p2), { key: p2, variant: "prod", now: "2026-12-25T11:00:00.000Z" });
    writeTargetCacheMarker(join(cacheRoot, p3), { key: p3, variant: "prod", now: "2026-12-25T12:00:00.000Z" });
    writeTargetCacheMarker(join(cacheRoot, d1), { key: d1, variant: "dev", now: "2026-12-25T09:00:00.000Z" });
    mkdirSync(join(cacheRoot, foreign), { recursive: true });
    mkdirSync(join(cacheRoot, unrelated), { recursive: true });
    assert.ok(existsSync(join(cacheRoot, p1, TARGET_CACHE_MARKER)));

    const res = pruneTargetCacheDirs(cacheRoot, "prod", { keep: 2, activeName: p3 });
    assert.deepEqual(res.kept.sort(), [p2, p3]);
    assert.deepEqual(res.pruned, [p1]);
    assert.equal(existsSync(join(cacheRoot, p1)), false);
    assert.equal(existsSync(join(cacheRoot, p2)), true);
    assert.equal(existsSync(join(cacheRoot, p3)), true);
    assert.equal(existsSync(join(cacheRoot, d1)), true);
    assert.equal(existsSync(join(cacheRoot, foreign)), true);
    assert.equal(existsSync(join(cacheRoot, unrelated)), true);
  });
});

test("Spec 43: buildWindowsRemoteScript uses persistent target cache, cleans all workspace crates, checks prod isolation, and supports --no-target-cache / warmOnly", () => {
  const cached = buildWindowsRemoteScript({
    remoteBase: "C:/ks-release-build/karya-prod-1.6.2-abcdef123456-1700000000000",
    version: "1.6.2",
    variant: "prod",
  });
  assert.ok(!cached.includes("\r"));
  assert.ok(cached.includes(DEFAULT_WIN_TARGET_CACHE_ROOT));
  assert.ok(cached.includes("target-cache-key"));
  assert.ok(cached.indexOf("target-cache-key") < cached.indexOf("set_version"), "cache key must be computed BEFORE set-version.mjs modifies Cargo.lock");
  assert.ok(cached.includes("cargo clean --release"));
  for (const crate of WORKSPACE_CRATES) {
    assert.ok(cached.includes(`-p ${crate}`), `clean list must include ${crate}`);
  }
  assert.ok(cached.includes("cargo_build_app"));
  assert.ok(cached.includes("cargo_build_ext"));
  assert.ok(cached.includes("check-production.mjs"));
  assert.ok(cached.includes("whisper_init_from_file"));
  assert.ok(cached.includes("ggml_backend"));
  assert.ok(cached.includes("cleanup_junction"));
  assert.ok(cached.includes("win-metrics.json"));
  assert.ok(cached.includes("prune-target-cache"));
  assert.equal(spawnSync("bash", ["-n"], { input: cached, encoding: "utf8" }).status, 0);

  const combined = buildWindowsRemoteScript({
    remoteBase: "C:/ks-release-build/karya-prod-1.6.2-abcdef123456-1700000000000",
    version: "1.6.2",
    variant: "prod",
    splitCargoBuild: false,
  });
  assert.ok(combined.includes("cargo_build_all"));
  assert.ok(!combined.includes("cargo_build_app"));
  assert.equal(spawnSync("bash", ["-n"], { input: combined, encoding: "utf8" }).status, 0);

  const fromZero = buildWindowsRemoteScript({
    remoteBase: "C:/ks-release-build/karya-prod-1.6.2-abcdef123456-1700000000000",
    version: "1.6.2",
    variant: "prod",
    useTargetCache: false,
  });
  assert.ok(!fromZero.includes("target-cache-key"));
  assert.ok(fromZero.includes('$RB_WIN/cargo-target'));
  assert.equal(spawnSync("bash", ["-n"], { input: fromZero, encoding: "utf8" }).status, 0);

  const warm = buildWindowsRemoteScript({
    remoteBase: "C:/ks-release-build/karya-prod-0.0.0-abcdef123456-1700000000000",
    version: "0.0.0",
    variant: "prod",
    warmOnly: true,
  });
  assert.ok(!warm.includes("make-msi.sh"));
  assert.ok(!warm.includes("pack-archives.mjs"));
  assert.ok(warm.includes("npm ci"));
  assert.ok(warm.includes("cargo_build_app"));
  assert.equal(spawnSync("bash", ["-n"], { input: warm, encoding: "utf8" }).status, 0);
});

test("Spec 43 step 5: app and extensions compile side by side, and a failure of either one stops the build", () => {
  const script = buildWindowsRemoteScript({
    remoteBase: "C:/ks-release-build/karya-prod-1.6.2-abcdef123456-1700000000000",
    version: "1.6.2",
    variant: "prod",
  });
  assert.ok(script.includes('CARGO_TARGET_DIR="$CARGO_TARGET_DIR/ext" cargo build'));
  assert.ok(script.includes("step cargo_build_ext nice -n 19 env"), "extensions must not take processor time from the app");
  assert.ok(script.includes("step clean_workspace_ext"));
  assert.ok(script.indexOf('ext/release/$f') < script.indexOf("whisper_init_from_file"), "extensions must be in place before the checks");
  const lines = script.split("\n");
  const from = lines.findIndex((l) => l.startsWith("( step cargo_build_app"));
  const to = lines.findIndex((l) => l.includes("cargo build FAILED"));
  assert.ok(from > 0 && to > from);
  const stepLine = lines.find((l) => l.startsWith("step() {"));
  const run = (fail) => spawnSync("bash", [], {
    encoding: "utf8",
    input: [
      "set -euo pipefail", "METRICS_STEPS=/dev/null", "export CARGO_TARGET_DIR=/t", stepLine,
      `cargo() { if [ "${fail}" = app ]; then return 3; fi; }`,
      `nice() { if [ "${fail}" = ext ]; then return 3; fi; }`,
      ...lines.slice(from, to + 1), "echo REACHED",
    ].join("\n"),
  });
  const good = run("none");
  assert.equal(good.status, 0, good.stderr);
  assert.ok(good.stdout.includes("REACHED"));
  for (const which of ["app", "ext"]) {
    const bad = run(which);
    assert.equal(bad.status, 1, which);
    assert.ok(!bad.stdout.includes("REACHED"), which);
  }
});

test("Spec 43 step 5: crates are uploaded again unless the Windows Cargo home was verified for this Cargo.lock", () => {
  const sha = "a".repeat(64);
  const ask = (exec, cargoLockSha = sha) => remoteHasCargoCache({ winHost: "win-test", winCargoHome: "C:/ks-release-cargo-home", cargoLockSha, exec });
  assert.equal(ask(() => `${sha}\r\n`), true);
  assert.equal(ask(() => "b".repeat(64)), false);
  assert.equal(ask(() => ""), false);
  assert.equal(ask(() => { throw new Error("ssh failed"); }), false);
  assert.equal(ask(() => "", ""), false);
  const script = buildWindowsRemoteScript({
    remoteBase: "C:/ks-release-build/karya-prod-1.6.2-abcdef123456-1700000000000",
    version: "1.6.2",
    variant: "prod",
    cargoLockSha: sha,
  });
  const marker = script.indexOf(`'${sha}' >`);
  assert.ok(script.indexOf('rm -f "$CARGO_POSIX/') < script.indexOf("tar -xf \"$2/cargo-cache.tar"), "marker goes before new crates arrive");
  assert.ok(script.indexOf("step verify_cargo_cache") < marker, "marker is written only after the checksums matched");
  assert.throws(() => buildWindowsRemoteScript({ remoteBase: "C:/ks-release-build/karya-prod-1.6.2-abcdef123456-1700000000000", version: "1.6.2", cargoLockSha: "x'; rm -rf /" }), /invalid Cargo.lock/);
});

test("Spec 43 / 21:18: recordDeviceRoundStatus and checkPreTagDeviceRound match check-release-proofs.mjs format", () => {
  const tree = "a".repeat(40);
  const sha = "b".repeat(40);
  const { description, anyFail } = formatDeviceRoundDescription(tree, ["mac=pass", "windows=pass"]);
  assert.equal(anyFail, false);
  assert.equal(description, `tree=${tree} mac=pass windows=pass`);
  assert.equal(extractTreeSha(description), tree);
  assert.equal(hasExactPlatformPass(description, "mac"), true);
  assert.equal(hasExactPlatformPass(description, "windows"), true);
  assert.throws(() => formatDeviceRoundDescription("short", ["mac=pass"]), /40-char/);
  assert.throws(() => formatDeviceRoundDescription(tree, ["bogus=pass"]), /unknown platform/);

  const calls = [];
  const fakeExec = (cmd, args) => {
    calls.push([cmd, ...args]);
    if (cmd === "git" && args.includes("--porcelain")) return "";
    if (cmd === "git" && args.at(-1).endsWith("^{tree}")) return `${tree}\n`;
    if (cmd === "git" && args.includes("rev-parse")) return `${sha}\n`;
    if (cmd === "git" && args.includes("rev-list")) return `${sha}\n`;
    if (cmd === "gh" && args[1] === "--method") return "";
    if (cmd === "gh") return JSON.stringify([{ context: DEVICE_ROUND_CONTEXT, state: "success", description }]);
    return "";
  };
  const rec = recordDeviceRoundStatus({ repo: "kslabs-apps/karya-code", commit: sha, results: ["mac=pass", "windows=pass"], exec: fakeExec });
  assert.equal(rec.state, "success");
  assert.equal(rec.description, `tree=${tree} mac=pass windows=pass`);
  const postCall = calls.find((c) => c[0] === "gh" && c.includes("POST"));
  assert.ok(postCall.includes(`context=${DEVICE_ROUND_CONTEXT}`));
  assert.ok(postCall.includes(`description=tree=${tree} mac=pass windows=pass`));

  assert.equal(checkPreTagDeviceRound({ repo: "kslabs-apps/karya-code", commit: sha, platforms: ["mac", "windows"], exec: fakeExec }).ok, true);
  const miss = checkPreTagDeviceRound({ repo: "kslabs-apps/karya-code", commit: sha, platforms: ["mac", "windows", "chrome"], exec: fakeExec });
  assert.equal(miss.ok, false);
  assert.match(miss.reason, /chrome=pass/);

  assert.throws(
    () => recordDeviceRoundStatus({
      repo: "kslabs-apps/karya-code",
      commit: sha,
      results: ["mac=pass"],
      exec: (_c, a) => (a.includes("--porcelain") ? " M file.rs\n" : ""),
    }),
    /dirty/,
  );
});

test("Spec 43 §3: formatReleaseMetrics emits one privacy-safe JSON line", () => {
  const line = formatReleaseMetrics({
    version: "1.6.2",
    variant: "prod",
    platform: "windows",
    commit: "abcdef1234567890abcdef1234567890abcdef12",
    targetCache: { enabled: true, hit: true, key: `v1-prod-${"c".repeat(16)}` },
    steps: { win_upload: 14.2, win: { cargo_build_all: 175 } },
    sizes: { "ks-code.exe": 22742016 },
    stops: [],
    totalSeconds: 229.4,
  });
  assert.ok(!line.includes("\n"));
  const parsed = JSON.parse(line);
  assert.equal(parsed.schema, 1);
  assert.equal(parsed.app, "karya-code");
  assert.equal(parsed.version, "1.6.2");
  assert.equal(parsed.commit, "abcdef123456");
  assert.equal(parsed.targetCache.hit, true);
  assert.equal(parsed.sizes["ks-code.exe"], 22742016);
  assert.equal(parsed.totalSeconds, 229.4);
  assert.ok(!line.includes("/Users/") && !line.includes("C:\\Users\\"));
});
