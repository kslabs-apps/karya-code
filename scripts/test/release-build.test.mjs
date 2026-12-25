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
  checkPowerStatus,
  checkReferencedWorkflows,
  defaultBuildPaths,
  evaluateReleaseFilesStatus,
  expectedPrimaryFiles,
  formatReleaseFilesDescription,
  isSafeRemoteBuildDir,
  isolatedBuildEnv,
  MIN_BATTERY_PERCENT,
  MIN_FREE_DISK_BYTES,
  parseCargoLockChecksums,
  parseCodesigningIdentities,
  parseKeychainList,
  parseReleaseFilesDescription,
  preflightMacSigningCert,
  RELEASE_FILES_CONTEXT,
  resolveKeychainSigningIdentity,
  runDryRunSelfCheck,
  runPreflight,
  uploadDraftRelease,
  verifyCargoCrateCache,
  verifyDraftDir,
  verifyMacCertMatch,
  verifyOwnBuildFiles,
  withReleaseVerifyTool,
  withSigningKeychain,
  writeChecksums,
} from "../release-build.mjs";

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
  assert.ok(names.indexOf("cargo-build-extensions") < names.indexOf("verify-mac-cert-match"));
  assert.ok(names.indexOf("verify-mac-cert-match") < names.indexOf("sign-app"));
  assert.ok(names.indexOf("sign-app") < names.indexOf("check-app-version"));
  assert.ok(names.indexOf("make-dmg") < names.indexOf("verify-dmg-identity"));
  assert.ok(mac.steps.find((s) => s.name === "make-dmg").cmd[3].endsWith(".dmg"));
  assert.ok(mac.steps.find((s) => s.name === "cargo-build-app").cmd.includes("--locked"));

  const win = buildPlan({ version: "1.6.0", commit: "a".repeat(40), os: "windows", variant: "prod", workRoot: "/tmp/ks-d45" });
  assert.equal(win.steps.find((s) => s.name === "make-msi").cmd[0], "C:\\Program Files\\Git\\bin\\bash.exe");
  assert.ok(win.steps.some((s) => s.name === "verify-msi-identity"));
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
