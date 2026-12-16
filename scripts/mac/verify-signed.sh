#!/bin/sh
# D52: checks a signed app. Certificate mode: the signature verifies, is not ad hoc, and the
# designated requirement names the app's identifier and THIS certificate (not a cdhash, which would
# change with every build and lose the macOS privacy grants). Ad hoc mode: says so.
#
#   scripts/mac/verify-signed.sh "<path>/Karya Code.app" [identity]
set -eu
APP=${1:?app bundle}
ID=${2:--}
BID=$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$APP/Contents/Info.plist")
fail() { echo "::error title=Mac signing::$1" >&2; exit 1; }
codesign --verify --deep --strict --verbose=2 "$APP" 2>&1 | tail -3
INFO=$(codesign -dv --verbose=4 "$APP" 2>&1)
DR=$(codesign -d -r- "$APP" 2>&1 | sed -n 's/^\(# \)\{0,1\}designated => //p')
if [ "$ID" = "-" ]; then
  printf '%s\n' "$INFO" | grep -q '^Signature=adhoc' || fail "expected an ad hoc signature"
  echo "verified: signed AD HOC; designated requirement is a cdhash, so privacy grants do not survive an update."
  exit 0
fi
printf '%s\n' "$INFO" | grep -q '^Signature=adhoc' && fail "the app is still signed ad hoc"
[ -n "$DR" ] || fail "the app has no designated requirement"
case "$DR" in *cdhash*) fail "the designated requirement is a cdhash, not the certificate: $DR" ;; esac
WANT=$(printf '%s' "$ID" | tr 'a-f' 'A-F')
printf '%s' "$DR" | tr 'a-z' 'A-Z' | grep -q "CERTIFICATE LEAF = H\"$WANT\"" || fail "the designated requirement does not name the suite certificate: $DR"
printf '%s' "$DR" | grep -q "identifier \"$BID\"" || fail "the designated requirement does not name $BID: $DR"
echo "verified: designated => $DR"
