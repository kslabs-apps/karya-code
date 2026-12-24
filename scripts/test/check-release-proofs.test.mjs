import assert from "node:assert/strict";
import { test } from "node:test";
import {
  checkCiPass,
  checkReleaseProofs,
  evaluateDeviceRound,
  isDocsOnly,
  resolveCodeCommit,
} from "../check-release-proofs.mjs";
import { buildStatusPayload, parseArgs } from "../record-device-round.mjs";

const TARGET_SHA = "1111111111111111111111111111111111111111";
const CODE_SHA = "2222222222222222222222222222222222222222";
const TARGET_TREE = "aaaaaaa111111111111111111111111111111111";
const CODE_TREE = "bbbbbbb222222222222222222222222222222222";
const STALE_TREE = "ccccccc333333333333333333333333333333333";

function makeGit({ targetTree = TARGET_TREE, codeSha = TARGET_SHA, codeTree = CODE_TREE, diff = "" } = {}) {
  return (args) => {
    const cmd = args.join(" ");
    if (cmd === `rev-parse ${TARGET_SHA}^{tree}`) return targetTree;
    if (cmd === `rev-parse ${CODE_SHA}^{tree}`) return codeTree;
    if (cmd.startsWith("log -n 1 --format=%H")) return codeSha;
    if (cmd === `diff --name-only ${CODE_SHA} ${TARGET_SHA}`) return diff;
    throw new Error(`unexpected git call: ${cmd}`);
  };
}

function makeApi({ runs = [], jobsByRun = {}, statusesBySha = {} } = {}) {
  return async (path) => {
    if (path.includes("/actions/workflows/ci.yml/runs")) return { workflow_runs: runs };
    const jobMatch = /\/actions\/runs\/(\d+)\/jobs/.exec(path);
    if (jobMatch) return { jobs: jobsByRun[jobMatch[1]] || [] };
    const statusMatch = /\/commits\/([0-9a-f]+)\/statuses/.exec(path);
    if (statusMatch) return statusesBySha[statusMatch[1]] || [];
    throw new Error(`unexpected API path: ${path}`);
  };
}

test("isDocsOnly identifies specs, docs, and markdown files", () => {
  assert.equal(isDocsOnly("specs/release.md"), true);
  assert.equal(isDocsOnly("docs/notes.txt"), true);
  assert.equal(isDocsOnly("README.md"), true);
  assert.equal(isDocsOnly("CHANGELOG.MD"), true);
  assert.equal(isDocsOnly("src/main.rs"), false);
  assert.equal(isDocsOnly(".github/workflows/release.yml"), false);
});

test("both proofs present passes", async () => {
  const res = await checkReleaseProofs({
    env: { GITHUB_REPOSITORY: "kslabs-apps/karya-code", KS_VARIANT: "prod", KS_PLATFORM: "all", KS_TARGET_SHA: TARGET_SHA },
    git: makeGit(),
    apiGet: makeApi({
      runs: [{ id: 101, event: "pull_request", conclusion: "success", head_commit: { tree_id: TARGET_TREE } }],
      jobsByRun: { 101: [{ name: "ci-pass", conclusion: "success" }] },
      statusesBySha: {
        [TARGET_SHA]: [{ context: "device-round", state: "success", description: `tree=${TARGET_TREE.slice(0, 12)} mac:pass windows:pass` }],
      },
    }),
  });
  assert.equal(res.ok, true);
  assert.equal(res.errors.length, 0);
  assert.equal(res.ci.runId, 101);
});

test("missing ci-pass fails naming ci-pass", async () => {
  const res = await checkReleaseProofs({
    env: { GITHUB_REPOSITORY: "kslabs-apps/karya-code", KS_VARIANT: "prod", KS_PLATFORM: "all", KS_TARGET_SHA: TARGET_SHA },
    git: makeGit(),
    apiGet: makeApi({
      runs: [{ id: 101, event: "push", conclusion: "success", head_commit: { tree_id: TARGET_TREE } }],
      jobsByRun: { 101: [{ name: "other-job", conclusion: "success" }] },
      statusesBySha: {
        [TARGET_SHA]: [{ context: "device-round", state: "success", description: `tree=${TARGET_TREE.slice(0, 12)} mac:pass windows:pass` }],
      },
    }),
  });
  assert.equal(res.ok, false);
  assert.equal(res.errors.length, 1);
  assert.match(res.errors[0], /ci-pass/);
});

test("missing device-round fails naming device-round", async () => {
  const res = await checkReleaseProofs({
    env: { GITHUB_REPOSITORY: "kslabs-apps/karya-code", KS_VARIANT: "prod", KS_PLATFORM: "all", KS_TARGET_SHA: TARGET_SHA },
    git: makeGit(),
    apiGet: makeApi({
      runs: [{ id: 202, event: "workflow_dispatch", conclusion: "success", head_commit: { tree_id: TARGET_TREE } }],
      jobsByRun: { 202: [{ name: "ci-pass", conclusion: "success" }] },
      statusesBySha: { [TARGET_SHA]: [] },
    }),
  });
  assert.equal(res.ok, false);
  assert.equal(res.errors.length, 1);
  assert.match(res.errors[0], /device-round/);
});

test("both missing fails naming both proofs", async () => {
  const res = await checkReleaseProofs({
    env: { GITHUB_REPOSITORY: "kslabs-apps/karya-code", KS_VARIANT: "prod", KS_PLATFORM: "all", KS_TARGET_SHA: TARGET_SHA },
    git: makeGit(),
    apiGet: makeApi({ runs: [], statusesBySha: { [TARGET_SHA]: [] } }),
  });
  assert.equal(res.ok, false);
  assert.equal(res.errors.length, 2);
  assert.match(res.errors.join("\n"), /ci-pass/);
  assert.match(res.errors.join("\n"), /device-round/);
});

test("stale tree hash fails for both ci-pass and device-round", async () => {
  const ci = await checkCiPass({
    runs: [{ id: 303, event: "pull_request", conclusion: "success", head_commit: { tree_id: STALE_TREE } }],
    targetTree: TARGET_TREE,
    codeTree: TARGET_TREE,
    fetchJobs: async () => [{ name: "ci-pass", conclusion: "success" }],
  });
  assert.equal(ci.ok, false);

  const dev = evaluateDeviceRound({
    statusesBySha: {
      [TARGET_SHA]: [{ context: "device-round", state: "success", description: `tree=${STALE_TREE.slice(0, 12)} mac:pass windows:pass` }],
    },
    targetSha: TARGET_SHA,
    targetTree: TARGET_TREE,
    codeSha: TARGET_SHA,
    codeTree: TARGET_TREE,
    platform: "all",
  });
  assert.equal(dev.ok, false);
  assert.match(dev.reason, /tree=/);
});

test("docs-only commit after code commit accepts code commit proofs", async () => {
  const resolved = resolveCodeCommit(TARGET_SHA, makeGit({ codeSha: CODE_SHA, diff: "specs/release.md\nCHANGELOG.md\n" }));
  assert.equal(resolved.codeSha, CODE_SHA);
  assert.equal(resolved.codeTree, CODE_TREE);

  const res = await checkReleaseProofs({
    env: { GITHUB_REPOSITORY: "kslabs-apps/karya-code", KS_VARIANT: "prod", KS_PLATFORM: "all", KS_TARGET_SHA: TARGET_SHA },
    git: makeGit({ codeSha: CODE_SHA, diff: "specs/release.md\nCHANGELOG.md\n" }),
    apiGet: makeApi({
      runs: [{ id: 404, event: "pull_request", conclusion: "success", head_commit: { tree_id: CODE_TREE } }],
      jobsByRun: { 404: [{ name: "ci-pass", conclusion: "success" }] },
      statusesBySha: {
        [TARGET_SHA]: [],
        [CODE_SHA]: [{ context: "device-round", state: "success", description: `tree=${CODE_TREE.slice(0, 12)} mac:pass windows:pass` }],
      },
    }),
  });
  assert.equal(res.ok, true);
});

test("single-platform mac and windows tags require only their own platform", () => {
  const macOnly = { [TARGET_SHA]: [{ context: "device-round", state: "success", description: `tree=${TARGET_TREE.slice(0, 12)} mac:pass windows:skip` }] };
  assert.equal(evaluateDeviceRound({ statusesBySha: macOnly, targetSha: TARGET_SHA, targetTree: TARGET_TREE, codeSha: TARGET_SHA, codeTree: TARGET_TREE, platform: "mac" }).ok, true);
  const macMissingWin = evaluateDeviceRound({ statusesBySha: macOnly, targetSha: TARGET_SHA, targetTree: TARGET_TREE, codeSha: TARGET_SHA, codeTree: TARGET_TREE, platform: "windows" });
  assert.equal(macMissingWin.ok, false);
  assert.match(macMissingWin.reason, /windows/);

  const winOnly = { [TARGET_SHA]: [{ context: "device-round", state: "success", description: `tree=${TARGET_TREE.slice(0, 12)} mac:skip windows:pass` }] };
  assert.equal(evaluateDeviceRound({ statusesBySha: winOnly, targetSha: TARGET_SHA, targetTree: TARGET_TREE, codeSha: TARGET_SHA, codeTree: TARGET_TREE, platform: "windows" }).ok, true);
  const winMissingMac = evaluateDeviceRound({ statusesBySha: winOnly, targetSha: TARGET_SHA, targetTree: TARGET_TREE, codeSha: TARGET_SHA, codeTree: TARGET_TREE, platform: "all" });
  assert.equal(winMissingMac.ok, false);
  assert.match(winMissingMac.reason, /mac/);
});

test("variant=dev rehearsal skips production proof checks", async () => {
  const res = await checkReleaseProofs({
    env: { KS_VARIANT: "dev" },
    apiGet: async () => {
      throw new Error("should not call API for dev rehearsal");
    },
  });
  assert.equal(res.ok, true);
  assert.equal(res.skipped, true);
});

test("record-device-round builds expected status payload", () => {
  const opts = parseArgs(["--sha", TARGET_SHA, "--mac", "pass", "--windows", "pass", "--dry-run"]);
  const payload = buildStatusPayload(opts, () => TARGET_TREE);
  assert.deepEqual(payload, {
    context: "device-round",
    state: "success",
    description: `tree=${TARGET_TREE.slice(0, 12)} mac:pass windows:pass`,
  });

  const failPayload = buildStatusPayload(parseArgs(["--sha", TARGET_SHA, "--mac", "pass", "--windows", "fail"]), () => TARGET_TREE);
  assert.equal(failPayload.state, "failure");
});
