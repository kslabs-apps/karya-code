#!/bin/sh
# D52: puts the suite's self-signed code-signing certificate into a temporary keychain of this
# (CI) runner and says how the app is to be signed. Never prints a secret value.
#
#   scripts/mac/import-cert.sh
#
# Reads from the environment (set only on the step that runs this, from GitHub secrets):
#   KS_MAC_CERT_P12_BASE64   the .p12 file, base64
#   KS_MAC_CERT_PASSWORD     the .p12's password
#   KS_MAC_REQUIRE_CERT      "true": a missing certificate is an error, not an ad hoc fallback
#   RUNNER_TEMP, GITHUB_EVENT_NAME, GITHUB_OUTPUT, GITHUB_ENV (outside CI the results go to stdout)
# Gives (GITHUB_OUTPUT and GITHUB_ENV as mode, identity, keychain; env as KS_MAC_*):
#   mode      cert | adhoc
#   identity  the certificate's SHA-1 (cert) or "-" (adhoc): what scripts/mac/sign-app.sh takes
#   keychain  the temporary keychain (cert only): scripts/mac/remove-keychain.sh deletes it
# A pull request never gets a certificate, and one that has the secrets is an error.
set -eu
set +x

emit() {
  if [ -n "${GITHUB_OUTPUT:-}" ]; then printf '%s=%s\n' "$1" "$3" >> "$GITHUB_OUTPUT"; fi
  if [ -n "${GITHUB_ENV:-}" ]; then printf '%s=%s\n' "$2" "$3" >> "$GITHUB_ENV"; fi
  if [ -z "${GITHUB_OUTPUT:-}${GITHUB_ENV:-}" ]; then printf '%s=%s\n' "$2" "$3"; fi
}

P12=${KS_MAC_CERT_P12_BASE64:-}
PW=${KS_MAC_CERT_PASSWORD:-}

case "${GITHUB_EVENT_NAME:-}" in
  pull_request*)
    if [ -n "$P12$PW" ]; then
      echo "::error::Signing secrets reached a pull request run. They must never be given to one; remove them from this workflow's pull request path."
      exit 1
    fi
    echo "::warning title=Mac signing::A pull request run: signed ad hoc. Privacy grants (Full Disk Access) will not survive an update of this build."
    emit mode KS_MAC_MODE adhoc
    emit identity KS_MAC_IDENTITY -
    exit 0
    ;;
esac

if [ -z "$P12" ] && [ -z "$PW" ]; then
  if [ "${KS_MAC_REQUIRE_CERT:-}" = "true" ]; then
    echo "::error title=Mac signing::KS_MAC_CERT_P12_BASE64 and KS_MAC_CERT_PASSWORD are not set, and a release must be signed with the suite certificate (D52). Set both secrets."
    exit 1
  fi
  echo "::warning title=Mac signing::The signing secrets are not set (a fork or a DEV rehearsal): this build is signed AD HOC. macOS privacy grants (Full Disk Access, folder access) will NOT survive an update of it."
  emit mode KS_MAC_MODE adhoc
  emit identity KS_MAC_IDENTITY -
  exit 0
fi
if [ -z "$P12" ] || [ -z "$PW" ]; then
  echo "::error title=Mac signing::Only one of KS_MAC_CERT_P12_BASE64 and KS_MAC_CERT_PASSWORD is set. Set both or neither."
  exit 1
fi

TMP=${RUNNER_TEMP:-$(mktemp -d)}
KC="$TMP/ks-mac-signing.keychain-db"
FILE="$TMP/ks-mac-signing.p12"
PEM="$TMP/ks-mac-signing.pem"
umask 077
# The .p12 never stays; the public certificate (PEM) stays until remove-keychain.sh has taken its trust away.
trap 'rm -f "$FILE"' EXIT

# Runs a command with a time limit (seconds) and no input, so nothing can wait for a person.
bounded() {
  secs=$1; shift
  "$@" < /dev/null &
  pid=$!
  n=0
  while kill -0 "$pid" 2>/dev/null; do
    if [ "$n" -ge $((secs * 5)) ]; then
      kill "$pid" 2>/dev/null; sleep 0.2; kill -9 "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
      return 124
    fi
    sleep 0.2; n=$((n + 1))
  done
  wait "$pid"
}
fail() { echo "::error title=Mac signing::$1"; exit 1; }
IN_CI=0
if [ -n "${GITHUB_ACTIONS:-}" ] || [ "${CI:-}" = "true" ]; then IN_CI=1; fi

KP=$(openssl rand -hex 24)
echo "::add-mask::$KP"
# Remember the keychain search list so the clean-up can put it back.
security list-keychains -d user | tr -d '"' | sed 's/^ *//' > "$TMP/ks-mac-keychains.list"
security create-keychain -p "$KP" "$KC"
emit keychain KS_MAC_KEYCHAIN "$KC"
security set-keychain-settings -lut 3600 "$KC"
security unlock-keychain -p "$KP" "$KC"

if ! printf '%s' "$P12" | base64 --decode > "$FILE" 2>/dev/null; then
  echo "::error title=Mac signing::KS_MAC_CERT_P12_BASE64 is not base64."
  exit 1
fi
if ! security import "$FILE" -k "$KC" -P "$PW" -f pkcs12 -T /usr/bin/codesign >/dev/null 2>&1; then
  echo "::error title=Mac signing::The certificate could not be imported: a wrong password or a damaged .p12."
  exit 1
fi
rm -f "$FILE"
# Without this codesign asks for the keychain password in a window: a hang. So a failure stops here.
if ! bounded 60 security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KP" "$KC" >/dev/null 2>&1; then
  fail "The signing key could not be opened for codesign (set-key-partition-list failed or timed out); signing would wait for a password window."
fi
# The temporary keychain goes first in the search list, so codesign finds the identity in it.
security list-keychains -d user -s "$KC" $(cat "$TMP/ks-mac-keychains.list")

IDS=$(security find-identity -p codesigning "$KC" | awk '$1 ~ /^[0-9]+\)$/ { print $2 }')
if [ "$(printf '%s\n' "$IDS" | grep -c .)" -ne 1 ]; then
  echo "::error title=Mac signing::The .p12 must hold exactly one code-signing identity."
  exit 1
fi
# A self-signed certificate is not trusted by default, and codesign will not use an untrusted identity.
# On CI the runner's passwordless sudo marks it trusted for code signing in the system keychain
# (remove-keychain.sh takes that away). Outside CI nothing is changed: it would open a window.
valid() { security find-identity -v -p codesigning "$KC" | grep -q "$IDS"; }
if ! valid; then
  [ "$IN_CI" = 1 ] || fail "The certificate is not trusted for code signing and this is not a CI runner, so it will not be changed (that would ask for a password). Trust it yourself or use ad hoc signing."
  security find-certificate -a -p "$KC" > "$PEM"
  echo "$IDS" > "$TMP/ks-mac-trusted.sha1"
  if ! bounded "${KS_MAC_TRUST_TIMEOUT:-30}" sudo -n security add-trusted-cert -d -r trustRoot -p codeSign -k /Library/Keychains/System.keychain "$PEM" >/dev/null 2>&1; then
    fail "The certificate could not be marked trusted for code signing (sudo -n security add-trusted-cert failed or timed out)."
  fi
  valid || fail "The certificate is imported and trusted, but macOS still does not list it as a valid code-signing identity."
fi
echo "::notice title=Mac signing::Signing with the suite certificate (SHA-1 $IDS)."
emit mode KS_MAC_MODE cert
emit identity KS_MAC_IDENTITY "$IDS"
