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
  cargo build --locked -p ks-code-browser --features dev --quiet
  cargo test --locked -p ks-code --quiet --features ks-selftest
  cargo test --locked -p ks-code-browser --quiet --features dev
  cargo test --locked -p ks-code-cli --quiet --features dev
  cargo test --locked -p ks-code-core --lib --features fake-provider,codex,gemini -- provider::tests::a_build_has_the_test_provider_only_with_its_feature --exact
  echo "PASS 02b-full-suite-dev mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}"
  REMOTE_STATUS="C:\\ks-windows-test\\dev\\karya-round-suite-dev-${SHORT}.txt"
  REPO_URL="$(git remote get-url origin)"
  WIN_TEST_JS="${KS_WIN_TEST_SCRIPT:-../../KS-Suite/scripts/win-test.mjs}"
  cleanup() {
    run_win_ps "if (Test-Path 'C:/ks-windows-test/dev/karya-round-suite-dev-${SHORT}.txt') { Remove-Item -Force 'C:/ks-windows-test/dev/karya-round-suite-dev-${SHORT}.txt' }" >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  PREP_SCRIPT="\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force 'C:/ks-windows-test/dev' | Out-Null; if ((Test-Path '${REMOTE_DIR}/.git') -and ((git -C '${REMOTE_DIR}' rev-parse HEAD 2>\$null).Trim() -ne '${SHA}')) { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; if (-not (Test-Path '${REMOTE_DIR}/.git')) { git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; git -C '${REMOTE_DIR}' checkout --quiet '${SHA}' }; if ((git -C '${REMOTE_DIR}' rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; Set-Location '${REMOTE_DIR}'; if (-not (Test-Path 'node_modules')) { npm ci --silent }"
  run_win_ps "$PREP_SCRIPT"
  node "$WIN_TEST_JS" run-ui-task \
    test-suite/win-cargo-test.ps1 \
    "$REMOTE_STATUS" \
    345 \
    -- \
    -RepoDir "C:\\ks-windows-test\\dev\\karya-round-${SHORT}" \
    -Variant dev
  echo "PASS 02b-full-suite-dev windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
