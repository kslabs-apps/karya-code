#!/usr/bin/env bash
set -euo pipefail

DEVICE="${KS_TEST_DEVICE:-mac}"
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"

if [ "$DEVICE" = "mac" ]; then
  cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::nothing_is_due_with_the_switch_off_or_in_a_dev_build --exact
  cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::models_keys_and_settings_survive_an_in_app_update --exact
  echo "PASS 04-update-keeps-data mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}-04"
  REPO_URL="$(git remote get-url origin)"
  cleanup() {
    ssh win-test "powershell -NoProfile -Command \"if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }\"" >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  ssh win-test "powershell -NoProfile -Command \"\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force 'C:/ks-windows-test/dev' | Out-Null; if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; Set-Location '${REMOTE_DIR}'; git checkout --quiet '${SHA}'; if ((git rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::nothing_is_due_with_the_switch_off_or_in_a_dev_build --exact; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo test --locked -p ks-code --lib --features ks-selftest -- updates::tests::models_keys_and_settings_survive_an_in_app_update --exact; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }\""
  echo "PASS 04-update-keeps-data windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
