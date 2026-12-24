import { strict as assert } from "node:assert";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const workflowPath = join(here, "..", "..", ".github", "workflows", "ci.yml");
const workflow = readFileSync(workflowPath, "utf8");

function extractCiPassScript(yaml) {
  const match = yaml.match(
    /# ci-pass script: begin\r?\n([\s\S]*?)\r?\n\s*# ci-pass script: end/,
  );
  assert.ok(match, "ci.yml must contain # ci-pass script: begin..end markers");
  const lines = match[1].split(/\r?\n/);
  const minIndent = lines
    .filter((l) => l.trim().length > 0)
    .reduce((min, l) => Math.min(min, l.match(/^ */)[0].length), Infinity);
  return lines.map((l) => l.slice(minIndent)).join("\n");
}

test("test job runs only on workflow_dispatch", () => {
  const testMatch = workflow.match(/\n  test:\r?\n([\s\S]*?)(?=\n  ci-pass:\r?\n)/);
  assert.ok(testMatch, "ci.yml must define a test job");
  assert.match(testMatch[1], /^\s+if:\s+github\.event_name == 'workflow_dispatch'\s*$/m);
});

test("ci-pass job has if: always(), needs: [test], and runs fast checks", () => {
  const ciPassMatch = workflow.match(/\n  ci-pass:\r?\n([\s\S]*)$/);
  assert.ok(ciPassMatch, "ci.yml must define a ci-pass job");
  const ciPassBlock = ciPassMatch[1];
  assert.match(ciPassBlock, /^\s+if:\s+always\(\)\s*$/m);
  assert.match(ciPassBlock, /^\s+needs:\s+\[test\]\s*$/m);
  for (const check of [
    "node node_modules/ks-utility/typescript/tools/suite-check.mjs .",
    "npm run test:lang",
    "npm test",
  ]) {
    assert.ok(ciPassBlock.includes(check), `ci-pass must run: ${check}`);
  }
  assert.ok(!workflow.includes("licences.mjs check"), "ci.yml must not run licences.mjs check (D92)");
});

test("test job runs prod and dev variants in parallel matrix with cargo test and clippy", () => {
  assert.match(workflow, /^\s+variant:\s+\[prod,\s*dev\]\s*$/m);
  assert.match(workflow, /^\s+fail-fast:\s+false\s*$/m);

  // prod checks
  assert.match(workflow, /cargo test --locked --workspace --quiet\b(?!.*ks-selftest)/);
  assert.match(workflow, /cargo clippy --locked --workspace --all-targets --quiet -- -D warnings/);

  // dev checks
  assert.match(workflow, /cargo test --locked --workspace --quiet --features ks-selftest/);
  assert.match(
    workflow,
    /cargo clippy --locked --workspace --all-targets --quiet --features ks-selftest -- -D warnings/,
  );
});

test("dev leg skips setup-node and npm ci", () => {
  const setupNodeMatch = workflow.match(
    /- uses: actions\/setup-node@[^\n]+\n\s+if:\s+matrix\.variant == 'prod'/,
  );
  assert.ok(setupNodeMatch, "setup-node must be guarded with if: matrix.variant == 'prod'");

  const npmCiMatch = workflow.match(
    /- if:\s+matrix\.variant == 'prod'\n\s+run:\s+npm ci/,
  );
  assert.ok(npmCiMatch, "npm ci must be guarded with if: matrix.variant == 'prod'");
});

test("ci-pass script exits 0 on success or skipped and 1 on failure or cancelled", () => {
  const script = extractCiPassScript(workflow);
  const cases = [
    ["success", 0],
    ["skipped", 0],
    ["failure", 1],
    ["cancelled", 1],
  ];
  for (const [result, expectedStatus] of cases) {
    const res = spawnSync("bash", ["-c", script], {
      env: { ...process.env, NEEDS_TEST: result },
      encoding: "utf8",
    });
    assert.equal(
      res.status,
      expectedStatus,
      `NEEDS_TEST=${result} expected exit ${expectedStatus}, got ${res.status} (stderr: ${res.stderr})`,
    );
  }
});
