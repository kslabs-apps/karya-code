#!/usr/bin/env bash
set -euo pipefail

DEVICE="${KS_TEST_DEVICE:-mac}"
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"

if [ "$DEVICE" = "mac" ]; then
  DEV_DMG="${KS_DEV_DMG:-}"
  if [ -z "$DEV_DMG" ] || [ ! -f "$DEV_DMG" ]; then
    echo "FAIL: KS_DEV_DMG must point to the DEV .dmg built by release-build.mjs for commit $SHA" >&2
    exit 1
  fi
  DMG_BASE="$(basename "$DEV_DMG")"
  if ! printf '%s' "$DMG_BASE" | grep -qE '^ks-code-dev-[0-9]+\.[0-9]+\.[0-9]+-macos-arm64\.dmg$'; then
    echo "FAIL: refusing non-DEV disk image '$DMG_BASE' (expected ks-code-dev-X.Y.Z-macos-arm64.dmg)" >&2
    exit 1
  fi
  case "$DEV_DMG" in
    *"$SHORT"*) ;;
    *)
      echo "FAIL: KS_DEV_DMG path does not match commit $SHORT: $DEV_DMG" >&2
      exit 1
      ;;
  esac
  META_DIR="$(dirname "$DEV_DMG")/../meta-${SHORT}"
  META_JSON="$META_DIR/build-meta.json"
  META_SUMS="$META_DIR/SHA256SUMS"
  if [ ! -f "$META_JSON" ]; then
    echo "FAIL: missing build-meta.json at $META_JSON" >&2
    exit 1
  fi
  node -e '
    const fs = require("node:fs");
    const meta = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
    if (meta.variant !== "dev") { console.error("FAIL: build-meta variant is not dev: " + meta.variant); process.exit(1); }
    if (meta.commit !== process.argv[2]) { console.error("FAIL: build-meta commit " + meta.commit + " != " + process.argv[2]); process.exit(1); }
  ' "$META_JSON" "$SHA"
  if [ ! -f "$META_SUMS" ]; then
    echo "FAIL: missing SHA256SUMS at $META_SUMS" >&2
    exit 1
  fi
  sha256_file() {
    if command -v shasum >/dev/null 2>&1; then
      shasum -a 256 "$1" | awk '{print $1}' | tr 'A-F' 'a-f'
    elif command -v sha256sum >/dev/null 2>&1; then
      sha256sum "$1" | awk '{print $1}' | tr 'A-F' 'a-f'
    else
      node -e 'const fs=require("node:fs"),c=require("node:crypto");const h=c.createHash("sha256");fs.createReadStream(process.argv[1]).on("data",d=>h.update(d)).on("end",()=>console.log(h.digest("hex"))).on("error",e=>{console.error(e.message);process.exit(1)})' "$1"
    fi
  }
  GOT_SHA="$(sha256_file "$DEV_DMG")"
  node -e '
    const fs = require("node:fs");
    const [sumsPath, targetName, gotSha] = process.argv.slice(1);
    const lines = fs.readFileSync(sumsPath, "utf8").split(/\r?\n/);
    let expected = null;
    for (const line of lines) {
      const m = /^([0-9A-Fa-f]{64})\s+\*?(.+)$/.exec(line.trim());
      if (m && m[2].trim() === targetName) {
        expected = m[1].toLowerCase();
        break;
      }
    }
    if (!expected) {
      console.error("FAIL: missing SHA256SUMS entry for " + targetName + " in " + sumsPath);
      process.exit(1);
    }
    if (expected !== gotSha) {
      console.error("FAIL: SHA-256 mismatch for " + targetName + ": got " + gotSha + ", expected " + expected);
      process.exit(1);
    }
  ' "$META_SUMS" "$DMG_BASE" "$GOT_SHA"

  mkdir -p "$HOME/aiDevTest"
  TMP_DATA="$(mktemp -d "$HOME/aiDevTest/karya-round-data-${SHORT}.XXXXXX")"
  TMP_APP_DIR="$(mktemp -d "$HOME/aiDevTest/karya-packed-app-${SHORT}.XXXXXX")"
  MOUNT_DIR="$(mktemp -d "$HOME/aiDevTest/karya-dmg-mount-${SHORT}.XXXXXX")"
  chmod 700 "$TMP_DATA" "$TMP_APP_DIR" "$MOUNT_DIR"
  MOUNTED=0
  cleanup() {
    if [ "$MOUNTED" = "1" ]; then
      hdiutil detach "$MOUNT_DIR" -force >/dev/null 2>&1 || true
    fi
    rm -rf "$TMP_DATA" "$TMP_APP_DIR" "$MOUNT_DIR"
  }
  trap cleanup EXIT

  PROD_DIR="$HOME/Library/Application Support/com.ks.code"
  hash_mac_prod() {
    for f in settings.toml conversations.db model-keys.json; do
      p="$PROD_DIR/$f"
      if [ -f "$p" ]; then
        echo "$f=$(sha256_file "$p")"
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

  hdiutil attach -nobrowse -readonly -mountpoint "$MOUNT_DIR" "$DEV_DMG" >/dev/null
  MOUNTED=1
  if [ -e "$MOUNT_DIR/Karya Code.app" ]; then
    echo "FAIL: production bundle 'Karya Code.app' found inside DEV .dmg" >&2
    exit 1
  fi
  SRC_APP="$MOUNT_DIR/Karya Code DEV.app"
  if [ ! -d "$SRC_APP" ]; then
    echo "FAIL: missing 'Karya Code DEV.app' inside $DEV_DMG" >&2
    exit 1
  fi
  BUNDLE_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$SRC_APP/Contents/Info.plist")"
  BUNDLE_NAME="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleName' "$SRC_APP/Contents/Info.plist")"
  if [ "$BUNDLE_ID" != "com.ks.code.dev" ] || [ "$BUNDLE_NAME" != "Karya Code DEV" ]; then
    echo "FAIL: unexpected DEV bundle identity (id=$BUNDLE_ID, name=$BUNDLE_NAME)" >&2
    exit 1
  fi
  PACKED_APP="$TMP_APP_DIR/Karya Code DEV.app"
  ditto "$SRC_APP" "$PACKED_APP"
  hdiutil detach "$MOUNT_DIR" -force >/dev/null
  MOUNTED=0

  KS_CODE_DATA_DIR="$TMP_DATA" \
    node node_modules/ks-utility/typescript/tools/run-selftest.mjs \
      "$PACKED_APP/Contents/MacOS/ks-code" --app ks-code --required selftest-required.json

  POST_HASHES="$(hash_mac_prod)"
  echo "mac_post_hashes=[$POST_HASHES]"
  if [ "$PRE_HASHES" != "$POST_HASHES" ]; then
    echo "FAIL: Mac prod Karya Code data changed! pre=[$PRE_HASHES] post=[$POST_HASHES]" >&2
    exit 1
  fi
  echo "PASS 03-gui-selftest mac sha=$SHA dmg=$DMG_BASE"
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
    50 \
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
