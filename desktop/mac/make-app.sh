#!/bin/sh
# Makes the macOS app from the built program (target/release/ks-code), with its icon, its version from
# Cargo.toml and the licences of what is in it. Not signed yet: scripts/mac/sign-app.sh does that.
#
#   desktop/mac/make-app.sh prod|dev <folder for the .app>
set -eu
VARIANT=${1:?prod or dev}
OUT=${2:?output folder}
cd "$(dirname "$0")/../.."
case "$VARIANT" in
  prod) NAME="Karya Code"; ID=com.ks.code; ICON=icon; CHECK=""; SCHEME=karya ;;
  dev) NAME="Karya Code DEV"; ID=com.ks.code.dev; ICON=icon-dev; CHECK=--dev; SCHEME=karya-dev ;;
  *) echo "prod or dev, not $VARIANT" >&2; exit 2 ;;
esac
PROGRAM=target/release/ks-code
# The program must be the variant its name says.
node scripts/check-production.mjs $CHECK "$PROGRAM"
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
APP="$OUT/$NAME.app"
[ ! -e "$APP" ] || { echo "$APP is already there" >&2; exit 1; }
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$PROGRAM" "$APP/Contents/MacOS/ks-code"
# The log helper, an extension that runs only while it is used (specs/logs.md).
cp target/release/karya-logs "$APP/Contents/MacOS/karya-logs"
cp "desktop/mac/$ICON.icns" "$APP/Contents/Resources/icon.icns"
cp LICENSE "$APP/Contents/Resources/LICENSE.txt"
node scripts/licences.mjs notices macos > "$APP/Contents/Resources/THIRD-PARTY-LICENSES.txt"
sed "s/@NAME@/$NAME/; s/@ID@/$ID/; s/@SCHEME@/$SCHEME/; s/@VERSION@/$VERSION/" desktop/mac/Info.plist > "$APP/Contents/Info.plist"
plutil -lint -s "$APP/Contents/Info.plist"
echo "app: $APP ($VERSION)"
