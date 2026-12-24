#!/usr/bin/env node
// Records the `device-round` commit status used by scripts/check-release-proofs.mjs (D82).
// Node standard library only.
//
//   node scripts/record-device-round.mjs --sha <commit> --mac <pass|fail|skip> --windows <pass|fail|skip>
//                                        [--repo owner/name] [--tree <hex>] [--target-url <url>] [--dry-run]

import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const VALID_RESULTS = new Set(["pass", "fail", "skip"]);

export function parseArgs(argv) {
  const out = { repo: "kslabs-apps/karya-code", dryRun: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--dry-run") out.dryRun = true;
    else if (arg === "--sha") out.sha = argv[++i];
    else if (arg === "--mac") out.mac = argv[++i];
    else if (arg === "--windows") out.windows = argv[++i];
    else if (arg === "--repo") out.repo = argv[++i];
    else if (arg === "--tree") out.tree = argv[++i];
    else if (arg === "--target-url") out.targetUrl = argv[++i];
    else throw new Error(`unknown argument: ${arg}`);
  }
  if (!out.sha || !/^[0-9a-f]{7,40}$/i.test(out.sha)) throw new Error("--sha <hex> is required");
  if (!VALID_RESULTS.has(out.mac)) throw new Error("--mac must be pass, fail, or skip");
  if (!VALID_RESULTS.has(out.windows)) throw new Error("--windows must be pass, fail, or skip");
  return out;
}

export function buildStatusPayload(opts, git = (args) => execFileSync("git", args, { encoding: "utf8" }).trim()) {
  const tree = (opts.tree || git(["rev-parse", `${opts.sha}^{tree}`])).slice(0, 12).toLowerCase();
  const state = opts.mac === "fail" || opts.windows === "fail" ? "failure" : "success";
  const description = `tree=${tree} mac:${opts.mac} windows:${opts.windows}`;
  const payload = { context: "device-round", state, description };
  if (opts.targetUrl) payload.target_url = opts.targetUrl;
  return payload;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    const payload = buildStatusPayload(opts);
    if (opts.dryRun) {
      console.log(JSON.stringify({ repo: opts.repo, sha: opts.sha, ...payload }, null, 2));
      process.exit(0);
    }
    const args = [
      "api",
      `repos/${opts.repo}/statuses/${opts.sha}`,
      "-X",
      "POST",
      "-f",
      `context=${payload.context}`,
      "-f",
      `state=${payload.state}`,
      "-f",
      `description=${payload.description}`,
    ];
    if (payload.target_url) args.push("-f", `target_url=${payload.target_url}`);
    execFileSync("gh", args, { stdio: "inherit" });
  } catch (err) {
    console.error(`::error::${err.message}`);
    process.exit(1);
  }
}
