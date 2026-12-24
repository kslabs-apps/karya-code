#!/usr/bin/env bash
set -euo pipefail

DEVICE="${KS_TEST_DEVICE:-mac}"
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"

if [ "$DEVICE" = "mac" ]; then
  cargo test --locked --workspace --quiet
  cargo build --locked -p ks-code-browser --features dev --quiet
  cargo test --locked --workspace --quiet --features ks-selftest
  echo "PASS 02-full-suite-prod-dev mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}-02"
  REPO_URL="$(git remote get-url origin)"
  cleanup() {
    ssh win-test "powershell -NoProfile -Command \"if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }\"" >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  ssh win-test "powershell -NoProfile -Command \"\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force 'C:/ks-windows-test/dev' | Out-Null; if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; Set-Location '${REMOTE_DIR}'; git checkout --quiet '${SHA}'; if ((git rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; npm ci --silent; cargo test --locked --workspace --quiet; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo build --locked -p ks-code-browser --features dev --quiet; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo test --locked --workspace --quiet --features ks-selftest; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }\""
  echo "PASS 02-full-suite-prod-dev windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
