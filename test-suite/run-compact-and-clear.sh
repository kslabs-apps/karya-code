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

TESTS=(
  "a1_1_clear_excludes_pre_clear_entries_from_context_view"
  "clear_divider_renders_at_up_to_seq_above_newer_messages"
  "compact_after_clear_excludes_cleared_secret_from_summary_and_request"
  "background_too_long_compact_in_thread_a_never_touches_open_thread_b"
  "compact_model_failure_and_empty_summary_keep_previous_record_and_show_error"
  "compact_stopped_or_closed_mid_flight_saves_nothing"
  "compact_checks_provider_consent_manual_asks_auto_skips"
  "compact_in_flight_cancelled_and_discarded_on_clear_undo_and_threshold"
  "compact_oversized_history_chunks_within_model_input_budget"
)

if [ "$DEVICE" = "mac" ]; then
  cargo test --locked -p ks-code-core --lib -- compact::tests
  cargo test --locked -p ks-code --lib --features ks-selftest -- "${TESTS[@]}"
  echo "PASS 03b-compact-and-clear mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}"
  REPO_URL="$(git remote get-url origin)"
  TEST_ARGS="${TESTS[*]}"
  SCRIPT="\$ErrorActionPreference='Continue'; New-Item -ItemType Directory -Force 'C:/ks-windows-test/dev' | Out-Null; if ((Test-Path '${REMOTE_DIR}/.git') -and ((git -C '${REMOTE_DIR}' rev-parse HEAD 2>\$null).Trim() -ne '${SHA}')) { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; if (-not (Test-Path '${REMOTE_DIR}/.git')) { git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; git -C '${REMOTE_DIR}' checkout --quiet '${SHA}'; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE } }; if ((git -C '${REMOTE_DIR}' rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; Set-Location '${REMOTE_DIR}'; cargo test --locked -p ks-code-core --lib -- compact::tests; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }; cargo test --locked -p ks-code --lib --features ks-selftest -- ${TEST_ARGS}; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }"
  run_win_ps "$SCRIPT"
  echo "PASS 03b-compact-and-clear windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
