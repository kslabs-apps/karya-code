#!/bin/sh
# Makes the Windows installer from the built program (target\release\ks-code.exe), with the version from
# Cargo.toml and the licences of what is in it. Runs in Git Bash, with WiX 3 (on GitHub's Windows
# images; its folder is in the variable WIX).
#
#   desktop/windows/make-msi.sh prod|dev <output.msi>
set -eu
VARIANT=${1:?prod or dev}
OUT=${2:?output msi}
case "$VARIANT" in
  prod) CHECK="" COMMAND="" ;;
  dev) CHECK=--dev COMMAND=--dev-command ;;
  *) echo "prod or dev, not $VARIANT" >&2; exit 2 ;;
esac
cd "$(dirname "$0")/../.."
# The program must be the variant the installer says.
node scripts/check-production.mjs $CHECK target/release/ks-code.exe
node scripts/check-production.mjs $COMMAND target/release/karya.exe
node scripts/check-production.mjs --names target/release/ks-code.exe target/release/karya.exe target/release/karya-logs.exe
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
TOOLS="$(cygpath -u "${WIX:?WiX 3 is not installed}")/bin"
mkdir -p target/msi "$(dirname "$OUT")"
node scripts/licences.mjs notices windows > target/msi/notices.txt
"$TOOLS/candle.exe" -nologo -arch x64 "-dVariant=$VARIANT" "-dVersion=$VERSION" '-dNotices=target\msi\notices.txt' \
  -out 'target\msi\installer.wixobj' 'desktop\windows\installer.wxs'
"$TOOLS/light.exe" -nologo -spdb -out "$(cygpath -w "$OUT")" 'target\msi\installer.wixobj'
echo "msi: $OUT ($VERSION)"
