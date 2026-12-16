#!/bin/sh
# D52: deletes the temporary keychain made by scripts/mac/import-cert.sh and restores the
# keychain search list. Run it in a step with `if: always()`. Never fails.
#
#   scripts/mac/remove-keychain.sh
#
# Reads KS_MAC_KEYCHAIN (set by import-cert.sh) and RUNNER_TEMP.
set +e
KC=${KS_MAC_KEYCHAIN:-}
TMP=${RUNNER_TEMP:-}
if [ -n "$KC" ]; then
  if [ -n "$TMP" ] && [ -s "$TMP/ks-mac-keychains.list" ]; then
    security list-keychains -d user -s $(cat "$TMP/ks-mac-keychains.list") >/dev/null 2>&1
  fi
  security delete-keychain "$KC" >/dev/null 2>&1
  rm -f "$KC"
fi
# Take away the trust import-cert.sh gave on a CI runner (bounded, no password window).
if [ -n "$TMP" ] && [ -s "$TMP/ks-mac-trusted.sha1" ]; then
  sha=$(cat "$TMP/ks-mac-trusted.sha1")
  bounded() { "$@" < /dev/null & p=$!; i=0; while kill -0 $p 2>/dev/null; do [ $i -ge 150 ] && { kill -9 $p 2>/dev/null; return 124; }; sleep 0.2; i=$((i+1)); done; wait $p; }
  [ -f "$TMP/ks-mac-signing.pem" ] && bounded sudo -n security remove-trusted-cert -d "$TMP/ks-mac-signing.pem" >/dev/null 2>&1
  bounded sudo -n security delete-certificate -Z "$sha" /Library/Keychains/System.keychain >/dev/null 2>&1
  rm -f "$TMP/ks-mac-trusted.sha1"
fi
if [ -n "$TMP" ]; then rm -f "$TMP/ks-mac-signing.p12" "$TMP/ks-mac-signing.pem" "$TMP/ks-mac-keychains.list"; fi
echo "Temporary signing keychain removed."
exit 0
