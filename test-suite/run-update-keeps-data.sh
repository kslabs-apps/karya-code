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
  cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::nothing_is_due_with_the_switch_off_or_in_a_dev_build --exact
  cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::models_keys_and_settings_survive_an_in_app_update --exact
  echo "PASS 04-update-keeps-data mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}"
  REPO_URL="$(git remote get-url origin)"
  cleanup() {
    run_win_ps "if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }" >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  SCRIPT="\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force 'C:/ks-windows-test/dev' | Out-Null; if ((Test-Path '${REMOTE_DIR}/.git') -and ((git -C '${REMOTE_DIR}' rev-parse HEAD 2>\$null).Trim() -ne '${SHA}')) { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; if (-not (Test-Path '${REMOTE_DIR}/.git')) { git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; git -C '${REMOTE_DIR}' checkout --quiet '${SHA}' }; if ((git -C '${REMOTE_DIR}' rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; Set-Location '${REMOTE_DIR}'; cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::nothing_is_due_with_the_switch_off_or_in_a_dev_build --exact; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::models_keys_and_settings_survive_an_in_app_update --exact; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }"
  run_win_ps "$SCRIPT"
  echo "PASS 04-update-keeps-data windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
