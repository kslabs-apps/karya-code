#!/usr/bin/env bash
set -euo pipefail

DEVICE="${KS_TEST_DEVICE:-mac}"
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"

if [ "$DEVICE" = "mac" ]; then
  node node_modules/ks-utility/typescript/tools/suite-check.mjs .
  npm run test:lang
  npm test
  node scripts/licences.mjs check
  cargo clippy --locked --workspace --all-targets --quiet -- -D warnings
  cargo clippy --locked --workspace --all-targets --quiet --features ks-selftest -- -D warnings
  echo "PASS 01-clippy-and-checks mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}-01"
  REPO_URL="$(git remote get-url origin)"
  cleanup() {
    ssh win-test "powershell -NoProfile -Command \"if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }\"" >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  ssh win-test "powershell -NoProfile -Command \"\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force 'C:/ks-windows-test/dev' | Out-Null; if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; Set-Location '${REMOTE_DIR}'; git checkout --quiet '${SHA}'; if ((git rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; npm ci --silent; node node_modules/ks-utility/typescript/tools/suite-check.mjs .; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; npm run test:lang; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; npm test; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; node scripts/licences.mjs check; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo clippy --locked --workspace --all-targets --quiet -- -D warnings; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo clippy --locked --workspace --all-targets --quiet --features ks-selftest -- -D warnings; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }\""
  echo "PASS 01-clippy-and-checks windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
