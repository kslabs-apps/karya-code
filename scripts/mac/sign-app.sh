#!/bin/sh
# D52: signs a built Mac app with one stable identity: nested code first (deepest first), then the
# app, whose designated requirement is the app's identifier and the certificate (never a cdhash),
# so macOS keeps its privacy grants (Full Disk Access, folder access) across updates.
#
#   scripts/mac/sign-app.sh "<path>/Karya Code.app" [identity] [entitlements.plist]
#
# identity: the certificate's SHA-1 (from scripts/mac/import-cert.sh) or "-" for an ad hoc
# signature (the default; the grants then do not survive an update). Hardened runtime, no
# timestamp server (a self-signed certificate has none), and no entitlements unless a file with them is
# given: Karya Code has none, Karya Voice needs the one for the microphone.
# Nested code never gets them.
set -eu
APP=${1:?app bundle}
ID=${2:--}
ENT=${3:-}
[ -d "$APP/Contents" ] || { echo "not an app bundle: $APP" >&2; exit 1; }
plist() { /usr/libexec/PlistBuddy -c "Print :$1" "$APP/Contents/Info.plist"; }
BID=$(plist CFBundleIdentifier)
MAIN="$APP/Contents/MacOS/$(plist CFBundleExecutable)"
sign() { codesign --force --options runtime --timestamp=none --sign "$ID" "$@"; }

# Nested code: Mach-O files and nested bundles, the deepest first, so a bundle is sealed over
# files that are already signed. The app's own program is signed with the app. No --deep.
LIST=$(mktemp)
trap 'rm -f "$LIST"' EXIT
find "$APP/Contents" -path "*/_CodeSignature" -prune -o \
  \( -type d \( -name '*.framework' -o -name '*.app' -o -name '*.xpc' -o -name '*.appex' \) -print \) -o \
  \( -type f -print \) | while IFS= read -r f; do
  [ "$f" = "$MAIN" ] && continue
  if [ -d "$f" ] || file -b "$f" | grep -q '^Mach-O'; then
    printf '%s\t%s\n' "$(printf '%s' "$f" | awk -F/ '{ print NF }')" "$f"
  fi
done | sort -t "$(printf '\t')" -k1,1nr | cut -f2- > "$LIST"
N=0
while IFS= read -r f; do
  sign "$f"
  N=$((N + 1))
done < "$LIST"

if [ "$ID" = "-" ]; then
  sign -i "$BID" ${ENT:+--entitlements "$ENT"} "$APP"
  echo "signed AD HOC (no certificate): $APP ($N nested). Privacy grants will not survive an update."
else
  REQ=$(mktemp)
  trap 'rm -f "$LIST" "$REQ"' EXIT
  printf 'designated => identifier "%s" and certificate leaf = H"%s"\n' "$BID" "$(printf '%s' "$ID" | tr 'A-F' 'a-f')" > "$REQ"
  sign -i "$BID" -r "$REQ" ${ENT:+--entitlements "$ENT"} "$APP"
  echo "signed with the suite certificate: $APP ($N nested)"
fi
codesign --verify --deep --strict "$APP"
