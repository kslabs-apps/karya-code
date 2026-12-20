#!/bin/sh
# Makes "Karya Computer.app" (specs/karya-computer.md): karya-computer as an app of its own, with its own permission.
#
#   scripts/mac/make-computer-app.sh <folder> [dev|release] [identity] [program]
#
# identity: as for sign-app.sh. Signed ad hoc it is a new program to macOS after each build.
# program: the one that is built already. Then nothing is compiled here, as the signing key may be in reach.
set -eu
OUT=${1:?folder}
KIND=${2:-dev}
BUILT=${4:-}
case "$KIND" in
  dev) NAME="Karya Computer (DEV)" ID=com.ks.code.computer.dev ;;
  release) NAME="Karya Computer" ID=com.ks.code.computer ;;
  *) echo "dev or release, not $KIND" >&2; exit 1 ;;
esac
case "$OUT" in /Applications*) echo "never in $OUT" >&2; exit 1 ;; /*) ;; *) echo "a whole path, not $OUT" >&2; exit 1 ;; esac
APP="$OUT/$NAME.app"
[ ! -e "$APP" ] || { echo "$APP is already there" >&2; exit 1; }
cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$BUILT" ] || cargo build --locked --release -p ks-code-computer --bin karya-computer
mkdir -p "$APP/Contents/MacOS"
cp "${BUILT:-${CARGO_TARGET_DIR:-target}/release/karya-computer}" "$APP/Contents/MacOS/karya-computer"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>$ID</string>
  <key>CFBundleExecutable</key><string>karya-computer</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
</dict></plist>
PLIST
plutil -lint -s "$APP/Contents/Info.plist"
scripts/mac/sign-app.sh "$APP" "${3:--}"
echo "made: $APP ($VERSION)"
