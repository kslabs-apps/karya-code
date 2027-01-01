#!/bin/sh
# Makes the macOS disk image from the built (and signed) app, with an Applications link.
# System tools only.
#
#   desktop/mac/make-dmg.sh "<path>/Karya Code.app" <output.dmg>
set -eu
APP=${1:?app bundle}
DMG=${2:?output dmg}
NAME=$(basename "$APP" .app)
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/$NAME.app"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
# ULMO (LZMA) produces the smallest read-only disk image; requires macOS 10.15+ (Info.plist requires 13.0).
hdiutil create -quiet -volname "$NAME" -srcfolder "$STAGE" -fs HFS+ -format ULMO -ov "$DMG"
hdiutil verify -quiet "$DMG"
echo "dmg: $DMG"
