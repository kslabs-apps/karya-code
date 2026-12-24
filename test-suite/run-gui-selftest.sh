#!/usr/bin/env bash
set -euo pipefail

DEVICE="${KS_TEST_DEVICE:-mac}"
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"

if [ "$DEVICE" = "mac" ]; then
  TMP_OUT="$(mktemp -d "${TMPDIR:-/tmp}/karya-round-app-${SHORT}.XXXXXX")"
  TMP_DATA="$(mktemp -d "${TMPDIR:-/tmp}/karya-round-data-${SHORT}.XXXXXX")"
  chmod 700 "$TMP_DATA"
  cleanup() {
    rm -rf "$TMP_OUT" "$TMP_DATA"
  }
  trap cleanup EXIT
  CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
    cargo build --release --locked --features ks-selftest --bin ks-code --bin karya-logs
  sh desktop/mac/make-app.sh dev "$TMP_OUT"
  APP="$TMP_OUT/Karya Code DEV.app"
  codesign --force --deep --sign - "$APP"
  codesign --verify --deep --strict "$APP"
  OUT="$(KS_SELFTEST=1 KS_CODE_DATA_DIR="$TMP_DATA" "$APP/Contents/MacOS/ks-code")"
  echo "$OUT"
  echo "$OUT" | grep -q "KS_SELFTEST ks-code PASS"
  echo "PASS 03-gui-selftest mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}-03"
  REMOTE_DATA="C:/ks-windows-test/dev/karya-round-data-${SHORT}-03"
  REPO_URL="$(git remote get-url origin)"
  WIN_TEST_JS="${KS_WIN_TEST_SCRIPT:-../../KS-Suite/scripts/win-test.mjs}"
  cleanup() {
    ssh win-test "powershell -NoProfile -Command \"foreach (\$p in @('${REMOTE_DIR}','${REMOTE_DATA}')) { if (Test-Path \$p) { Remove-Item -Recurse -Force \$p } }\"" >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  HASH_CMD='foreach ($f in @("settings.toml","conversations.db")) { $p = Join-Path $env:APPDATA "Karya Code\$f"; if (Test-Path $p) { "$f=" + (Get-FileHash -Algorithm SHA256 $p).Hash } else { "$f=absent" } }'
  PRE_HASHES="$(ssh win-test "powershell -NoProfile -Command '$HASH_CMD'")"
  ssh win-test "powershell -NoProfile -Command \"\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force '${REMOTE_DATA}' | Out-Null; if (Test-Path '${REMOTE_DIR}') { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; Set-Location '${REMOTE_DIR}'; git checkout --quiet '${SHA}'; if ((git rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; npm ci --silent; cargo build --locked --features ks-selftest --bin ks-code; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }\""
  node "$WIN_TEST_JS" run-ui-task \
    --exe "${REMOTE_DIR}/target/debug/ks-code.exe" \
    --env "KS_SELFTEST=1" \
    --env "KS_CODE_DATA_DIR=${REMOTE_DATA}" \
    --timeout 120
  POST_HASHES="$(ssh win-test "powershell -NoProfile -Command '$HASH_CMD'")"
  if [ "$PRE_HASHES" != "$POST_HASHES" ]; then
    echo "FAIL: prod Karya Code data changed! pre=[$PRE_HASHES] post=[$POST_HASHES]" >&2
    exit 1
  fi
  echo "PASS 03-gui-selftest windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
