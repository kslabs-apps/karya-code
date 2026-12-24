#!/usr/bin/env bash
set -euo pipefail

DEVICE="${KS_TEST_DEVICE:-mac}"
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"

if [ "$DEVICE" = "mac" ]; then
  mkdir -p "$HOME/aiDevTest"
  TMP_DATA="$(mktemp -d "$HOME/aiDevTest/karya-round-data-${SHORT}.XXXXXX")"
  chmod 700 "$TMP_DATA"
  cleanup() {
    rm -rf "$TMP_DATA"
  }
  trap cleanup EXIT

  PROD_DIR="$HOME/Library/Application Support/com.ks.code"
  hash_mac_prod() {
    for f in settings.toml conversations.db model-keys.json; do
      p="$PROD_DIR/$f"
      if [ -f "$p" ]; then
        echo "$f=$(shasum -a 256 "$p" | awk '{print $1}')"
      else
        echo "$f=absent"
      fi
    done
  }
  PRE_HASHES="$(hash_mac_prod)"
  echo "mac_pre_hashes=[$PRE_HASHES]"
  if [ -d "/Applications/Karya Code.app" ]; then
    if echo "$PRE_HASHES" | grep -q "=absent"; then
      echo "FAIL: /Applications/Karya Code.app is installed but prod data file missing in $PROD_DIR" >&2
      exit 1
    fi
  fi

  cargo build --locked --features ks-selftest --bin ks-code --bin karya-logs
  KS_CODE_DATA_DIR="$TMP_DATA" \
    node node_modules/ks-utility/typescript/tools/run-selftest.mjs \
      target/debug/ks-code --app ks-code --required selftest-required.json

  POST_HASHES="$(hash_mac_prod)"
  echo "mac_post_hashes=[$POST_HASHES]"
  if [ "$PRE_HASHES" != "$POST_HASHES" ]; then
    echo "FAIL: Mac prod Karya Code data changed! pre=[$PRE_HASHES] post=[$POST_HASHES]" >&2
    exit 1
  fi
  echo "PASS 03-gui-selftest mac sha=$SHA"
elif [ "$DEVICE" = "windows" ]; then
  REMOTE_DIR="C:/ks-windows-test/dev/karya-round-${SHORT}"
  REMOTE_DATA="C:/ks-windows-test/dev/karya-round-data-${SHORT}"
  REMOTE_STATUS="C:\\ks-windows-test\\dev\\karya-round-status-${SHORT}.txt"
  REPO_URL="$(git remote get-url origin)"
  WIN_TEST_JS="${KS_WIN_TEST_SCRIPT:-../../KS-Suite/scripts/win-test.mjs}"

  run_win_ps() {
    local enc prefix
    prefix='$ProgressPreference="SilentlyContinue"; $env:PATH="$env:USERPROFILE\.cargo\bin;C:\Program Files\nodejs;C:\Program Files\Git\bin;C:\Program Files\Git\cmd;$env:PATH"; $env:CARGO_TARGET_DIR="C:\ks-windows-test\build\karya-target"; '
    enc="$(printf '%s%s' "$prefix" "$1" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n')"
    ssh win-test "powershell -NoProfile -NonInteractive -EncodedCommand $enc"
  }

  cleanup() {
    run_win_ps "foreach (\$p in @('${REMOTE_DATA}','C:/ks-windows-test/dev/karya-round-status-${SHORT}.txt')) { if (Test-Path \$p) { Remove-Item -Recurse -Force \$p } }" >/dev/null 2>&1 || true
  }
  trap cleanup EXIT

  HASH_SCRIPT='$installed = Test-Path "$env:LOCALAPPDATA\com.ks.code"; if (-not $installed) { $installed = [bool](Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*","HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*" -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq "Karya Code" }) }; Write-Output "installed=$installed"; foreach ($f in @("settings.toml","conversations.db")) { $p = Join-Path $env:LOCALAPPDATA "com.ks.code\$f"; if (Test-Path $p) { Write-Output ("$f=" + (Get-FileHash -Algorithm SHA256 $p).Hash) } else { Write-Output "$f=absent" } }'
  PRE_HASHES="$(run_win_ps "$HASH_SCRIPT")"
  echo "pre_hashes=[$PRE_HASHES]"
  if echo "$PRE_HASHES" | grep -qi "installed=True"; then
    if echo "$PRE_HASHES" | grep -q "=absent"; then
      echo "FAIL: Karya Code is installed on Windows but prod data file missing in %LOCALAPPDATA%\\com.ks.code" >&2
      exit 1
    fi
  fi

  BUILD_SCRIPT="\$ErrorActionPreference='Stop'; New-Item -ItemType Directory -Force '${REMOTE_DATA}','C:/ks-windows-test/build/karya-target' | Out-Null; if ((Test-Path '${REMOTE_DIR}/.git') -and ((git -C '${REMOTE_DIR}' rev-parse HEAD 2>\$null).Trim() -ne '${SHA}')) { Remove-Item -Recurse -Force '${REMOTE_DIR}' }; if (-not (Test-Path '${REMOTE_DIR}/.git')) { git clone --quiet '${REPO_URL}' '${REMOTE_DIR}'; git -C '${REMOTE_DIR}' checkout --quiet '${SHA}' }; if ((git -C '${REMOTE_DIR}' rev-parse HEAD).Trim() -ne '${SHA}') { throw 'SHA mismatch' }; Set-Location '${REMOTE_DIR}'; if (-not (Test-Path 'node_modules')) { npm ci --silent }; cargo build --locked --features ks-selftest --bin ks-code --bin karya-logs; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }"
  run_win_ps "$BUILD_SCRIPT"

  node "$WIN_TEST_JS" run-ui-task \
    test-suite/win-selftest.ps1 \
    "$REMOTE_STATUS" \
    150 \
    -- \
    -RepoDir "C:\\ks-windows-test\\dev\\karya-round-${SHORT}" \
    -DataDir "C:\\ks-windows-test\\dev\\karya-round-data-${SHORT}"

  POST_HASHES="$(run_win_ps "$HASH_SCRIPT")"
  echo "post_hashes=[$POST_HASHES]"
  if [ "$PRE_HASHES" != "$POST_HASHES" ]; then
    echo "FAIL: prod Karya Code data changed! pre=[$PRE_HASHES] post=[$POST_HASHES]" >&2
    exit 1
  fi
  echo "PASS 03-gui-selftest windows sha=$SHA"
else
  echo "Unsupported KS_TEST_DEVICE=$DEVICE" >&2
  exit 2
fi
