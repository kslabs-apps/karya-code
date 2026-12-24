#!/usr/bin/env node
// Fast D82 release proof gate: confirms `ci-pass` and `device-round` already succeeded for the
// target commit's tree (or the latest code commit when only docs changed since). Node stdlib only.
//
// Env:
//   GH_TOKEN            GitHub token with actions:read and statuses:read
//   GITHUB_REPOSITORY   owner/repo
//   KS_VARIANT          "dev" (skips with notice) or "prod" (default)
//   KS_PLATFORM         "all" (default), "mac", or "windows"
//   KS_TARGET_SHA       Target commit SHA (defaults to HEAD)

import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const ALLOWED_EVENTS = new Set(["pull_request", "push", "workflow_dispatch"]);

/** True when a repo-relative path is documentation only. */
export function isDocsOnly(filePath) {
  const norm = String(filePath).replace(/\\/g, "/").replace(/^\.\//, "");
  return norm.startsWith("specs/") || norm.startsWith("docs/") || norm.toLowerCase().endsWith(".md");
}

function defaultGit(args) {
  return execFileSync("git", args, { encoding: "utf8" }).trim();
}

/**
 * Resolves `{ targetSha, targetTree, codeSha, codeTree }`.
 * If commits between `codeSha` and `targetSha` touch only docs (`specs/**`, `docs/**`, `*.md`),
 * proofs from `codeSha`/`codeTree` are accepted as well as `targetSha`/`targetTree`.
 */
export function resolveCodeCommit(targetSha, git = defaultGit) {
  const targetTree = git(["rev-parse", `${targetSha}^{tree}`]);
  const codeSha = git(["log", "-n", "1", "--format=%H", targetSha, "--", ".", ":!specs/**", ":!docs/**", ":!**/*.md"]) || targetSha;
  if (codeSha === targetSha) {
    return { targetSha, targetTree, codeSha, codeTree: targetTree };
  }
  const changedRaw = git(["diff", "--name-only", codeSha, targetSha]);
  const changed = changedRaw ? changedRaw.split(/\r?\n/).filter(Boolean) : [];
  if (changed.every(isDocsOnly)) {
    const codeTree = git(["rev-parse", `${codeSha}^{tree}`]);
    return { targetSha, targetTree, codeSha, codeTree };
  }
  return { targetSha, targetTree, codeSha: targetSha, codeTree: targetTree };
}

/** Matches a platform pass token in a `device-round` status description without matching fail/skip. */
function hasPlatformPass(description, platform) {
  const explicitFail = new RegExp(`\\b${platform}(?:os)?\\s*[:=]\\s*(?:fail|failed|skip|skipped|pending)\\b`, "i");
  if (explicitFail.test(description)) return false;
  const explicitPass = new RegExp(`\\b${platform}(?:os)?\\s*[:=]\\s*pass\\b`, "i");
  if (explicitPass.test(description)) return true;
  return new RegExp(`\\b${platform}\\b`, "i").test(description);
}

/** Checks whether a `tree=<hex>` token (when present) matches either accepted tree SHA. */
export function treeMatches(description, trees) {
  const match = /\btree=([0-9a-f]{7,40})\b/i.exec(description);
  if (!match) return { ok: true, found: null };
  const hex = match[1].toLowerCase();
  const ok = trees.some((t) => t && t.toLowerCase().startsWith(hex));
  return { ok, found: hex };
}

/**
 * Evaluates Proof 1 (`ci-pass`) given workflow runs and a job fetcher.
 */
export async function checkCiPass({ runs, targetTree, codeTree, fetchJobs }) {
  const trees = new Set([targetTree, codeTree].filter(Boolean));
  const candidates = (runs || []).filter(
    (r) => r && r.conclusion === "success" && ALLOWED_EVENTS.has(r.event) && trees.has(r.head_commit?.tree_id),
  );
  for (const run of candidates) {
    const jobs = await fetchJobs(run.id);
    const ciPass = (jobs || []).find((j) => j && j.name === "ci-pass" && j.conclusion === "success");
    if (ciPass) {
      return { ok: true, runId: run.id, event: run.event, tree: run.head_commit.tree_id };
    }
  }
  return { ok: false, reason: "no successful ci.yml run with passing ci-pass job for target/code tree" };
}

/**
 * Evaluates Proof 2 (`device-round`) given commit statuses per SHA (targetSha checked before codeSha).
 */
export function evaluateDeviceRound({ statusesBySha, targetSha, targetTree, codeSha, codeTree, platform = "all" }) {
  const order = targetSha === codeSha ? [targetSha] : [targetSha, codeSha];
  const trees = [targetTree, codeTree].filter(Boolean);
  let chosen = null;
  let chosenSha = null;
  for (const sha of order) {
    const statuses = statusesBySha[sha] || [];
    const latest = statuses.find((s) => s && s.context === "device-round");
    if (latest) {
      chosen = latest;
      chosenSha = sha;
      break;
    }
  }
  if (!chosen) {
    return { ok: false, missing: ["device-round"], reason: "no device-round commit status found" };
  }
  if (chosen.state !== "success") {
    return { ok: false, missing: ["device-round"], reason: `device-round state is "${chosen.state}" on ${chosenSha}` };
  }
  const desc = String(chosen.description || "");
  const treeCheck = treeMatches(desc, trees);
  if (!treeCheck.ok) {
    return {
      ok: false,
      missing: ["device-round"],
      reason: `device-round tree=${treeCheck.found} does not match target/code tree`,
    };
  }
  const missingPlatforms = [];
  if (platform !== "windows" && !hasPlatformPass(desc, "mac")) missingPlatforms.push("mac");
  if (platform !== "mac" && !hasPlatformPass(desc, "windows")) missingPlatforms.push("windows");
  if (missingPlatforms.length > 0) {
    return {
      ok: false,
      missing: ["device-round"],
      missingPlatforms,
      reason: `device-round is missing passing platform(s): ${missingPlatforms.join(", ")}`,
    };
  }
  return { ok: true, sha: chosenSha, description: desc };
}

/** Full release-proof check with injectable `git` and `apiGet` for unit tests. */
export async function checkReleaseProofs({ env = process.env, git = defaultGit, apiGet }) {
  const variant = env.KS_VARIANT || "prod";
  if (variant === "dev") {
    return {
      ok: true,
      skipped: true,
      message: "DEV rehearsal: skipping production ci-pass and device-round proofs.",
    };
  }

  const repo = env.GITHUB_REPOSITORY;
  const targetSha = env.KS_TARGET_SHA || git(["rev-parse", "HEAD"]);
  const platform = env.KS_PLATFORM || "all";
  if (!repo) {
    return { ok: false, errors: ["GITHUB_REPOSITORY is required for production proof checks"] };
  }

  const { targetTree, codeSha, codeTree } = resolveCodeCommit(targetSha, git);
  const runsResp = await apiGet(`/repos/${repo}/actions/workflows/ci.yml/runs?status=success&per_page=50`);
  const ci = await checkCiPass({
    runs: runsResp?.workflow_runs || [],
    targetTree,
    codeTree,
    fetchJobs: async (runId) => {
      const jobsResp = await apiGet(`/repos/${repo}/actions/runs/${runId}/jobs?per_page=100`);
      return jobsResp?.jobs || [];
    },
  });

  const statusesBySha = {};
  statusesBySha[targetSha] = await apiGet(`/repos/${repo}/commits/${targetSha}/statuses?per_page=50`);
  if (codeSha !== targetSha) {
    statusesBySha[codeSha] = await apiGet(`/repos/${repo}/commits/${codeSha}/statuses?per_page=50`);
  }
  const device = evaluateDeviceRound({ statusesBySha, targetSha, targetTree, codeSha, codeTree, platform });

  const errors = [];
  if (!ci.ok) errors.push(`missing proof ci-pass: ${ci.reason}`);
  if (!device.ok) errors.push(`missing proof device-round: ${device.reason}`);
  return { ok: errors.length === 0, skipped: false, targetSha, targetTree, codeSha, codeTree, ci, device, errors };
}

function makeApiGet(token) {
  return async (path) => {
    const headers = {
      Accept: "application/vnd.github+json",
      "X-GitHub-Api-Version": "2022-11-28",
      "User-Agent": "karya-code-release-proofs",
    };
    if (token) headers.Authorization = `Bearer ${token}`;
    const res = await fetch(`https://api.github.com${path}`, { headers });
    if (!res.ok) {
      throw new Error(`GitHub API ${path} returned ${res.status}: ${await res.text()}`);
    }
    return res.json();
  };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const token = process.env.GH_TOKEN;
  const variant = process.env.KS_VARIANT || "prod";
  if (variant !== "dev" && !token) {
    console.error("::error::GH_TOKEN is required to check ci-pass and device-round proofs.");
    process.exit(1);
  }
  try {
    const result = await checkReleaseProofs({ env: process.env, apiGet: makeApiGet(token) });
    if (result.skipped) {
      console.log(`::notice::${result.message}`);
      process.exit(0);
    }
    if (!result.ok) {
      for (const err of result.errors) console.error(`::error::${err}`);
      process.exit(1);
    }
    console.log(
      `Proofs OK for ${result.targetSha.slice(0, 12)} (code ${result.codeSha.slice(0, 12)}, tree ${result.codeTree.slice(0, 12)}): ` +
        `ci-pass run ${result.ci.runId} (${result.ci.event}), device-round "${result.device.description}"`,
    );
  } catch (err) {
    console.error(`::error::failed to check release proofs: ${err.message}`);
    process.exit(1);
  }
}
