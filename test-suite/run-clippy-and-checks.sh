#!/usr/bin/env bash
set -euo pipefail

DEVICE="${KS_TEST_DEVICE:-mac}"
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"

run_win_ps() {
  local enc prefix
  prefix='$ProgressPreference="SilentlyContinue"; $env:PATH="$env:USERPROFILE\.cargo\bin;C:\Program Files\nodejs;C:\Program Files\Git\bin;C:\Program Files\Git\cmd;$env:PATH"; $env:CARGO_TARGET_DIR="C:\ks-windows-test\build\karya-target"; New-Item -ItemType Directory -Force $env:CARGO_TARGET_DIR | Out-Null; '
  enc="$(printf '%s%s' "$prefix" "$1" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n')"
  ssh win-test "powershell -NoProfile -NonInteractive -EncodedCommand $enc"
}

if [ "$DEVICE" = "mac" ]; then
  node node_modules/ks-utility/typescript/tools/suite-check.mjs .
  npm run test:lang
  npm test
  node scripts/licences.mjs check
  cargo clippy --locked --workspace --all-targets --quiet -- -D warnings
  cargo clippy --locked --workspace --all-targets --quiet --features ks-selftest -- -D warnings
  echo "PASS 01-clippy-and-checks mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}"
  REPO_URL="$(git remote get-url origin)"
  SCRIPT="\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force 'C:/ks-windows-test/dev' | Out-Null; if ((Test-Path '${REMOTE_DIR}/.git') -and ((git -C '${REMOTE_DIR}' rev-parse HEAD 2>\$null).Trim() -ne '${SHA}')) { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; if (-not (Test-Path '${REMOTE_DIR}/.git')) { git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; git -C '${REMOTE_DIR}' checkout --quiet '${SHA}' }; if ((git -C '${REMOTE_DIR}' rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; Set-Location '${REMOTE_DIR}'; if (-not (Test-Path 'node_modules')) { npm ci --silent }; node node_modules/ks-utility/typescript/tools/suite-check.mjs .; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; npm run test:lang; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; npm test; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; node scripts/licences.mjs check; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo clippy --locked --workspace --all-targets --quiet -- -D warnings; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo clippy --locked --workspace --all-targets --quiet --features ks-selftest -- -D warnings; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }"
  run_win_ps "$SCRIPT"
  echo "PASS 01-clippy-and-checks windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
