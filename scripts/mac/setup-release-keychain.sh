#!/bin/sh
# Spec 23 §4a (Point 2, updated 2026-12-25 06:30): one-time interactive setup for the owner's
# dedicated macOS release signing keychain (default: ks-release). Run directly in Terminal by
# the owner ONLY — never by an agent:
#
#   sh scripts/mac/setup-release-keychain.sh <backup-dir> [ref-app]
#   sh scripts/mac/setup-release-keychain.sh <file.p12> <file.password.enc> [ref-app]
#
# The backup created by ks-forge/scripts/mac/make-signing-cert.sh holds a .p12 file and a
# separate .password.enc file encrypted with /usr/bin/openssl enc -aes-256-cbc -pbkdf2 -salt.
# This script prompts hidden (/dev/tty) for the backup PASSPHRASE (not the .p12 password) and
# a new keychain password. It decrypts the .p12 password in memory via pipe, passes secrets to
# `security -i` over stdin only (never as CLI arguments, files, history, or logs), imports
# with `-T /usr/bin/codesign`, sets the key partition list, checks leaf SHA-256 against the
# installed app (/Applications/Karya Code.app by default), trusts the cert for codeSign ONLY,
# verifies validity, locks the keychain, and keeps it out of the default search list.
set -eu
set +x
umask 077

OPENSSL=/usr/bin/openssl
[ -x "$OPENSSL" ] || { echo "error: /usr/bin/openssl not found." >&2; exit 1; }

if [ "$#" -lt 1 ] || [ "$#" -gt 3 ]; then
  echo "usage: sh scripts/mac/setup-release-keychain.sh <backup-dir> [ref-app]" >&2
  echo "   or: sh scripts/mac/setup-release-keychain.sh <file.p12> <file.password.enc> [ref-app]" >&2
  echo "Passphrase and keychain password are prompted hidden in Terminal; never pass secrets as arguments." >&2
  exit 2
fi

for arg in "$@"; do
  case "$arg" in
    -*) echo "error: options are not accepted (never pass passphrase or password as an argument)." >&2; exit 2 ;;
  esac
done

P12=""
PW_ENC=""
REF_APP="/Applications/Karya Code.app"

if [ -d "$1" ]; then
  [ "$#" -le 2 ] || { echo "error: too many arguments for backup directory mode." >&2; exit 2; }
  BK_DIR=$1
  [ "$#" -eq 2 ] && REF_APP=$2
  P12_COUNT=0
  for f in "$BK_DIR"/*.p12; do
    [ -f "$f" ] || continue
    P12=$f
    P12_COUNT=$((P12_COUNT + 1))
  done
  ENC_COUNT=0
  for f in "$BK_DIR"/*.password.enc; do
    [ -f "$f" ] || continue
    PW_ENC=$f
    ENC_COUNT=$((ENC_COUNT + 1))
  done
  [ "$P12_COUNT" -eq 1 ] || { echo "error: expected exactly 1 .p12 file in $BK_DIR, found $P12_COUNT." >&2; exit 1; }
  [ "$ENC_COUNT" -eq 1 ] || { echo "error: expected exactly 1 .password.enc file in $BK_DIR, found $ENC_COUNT." >&2; exit 1; }
else
  [ "$#" -ge 2 ] || { echo "error: pass either <backup-dir> or both <file.p12> <file.password.enc>." >&2; exit 2; }
  P12=$1
  PW_ENC=$2
  [ "$#" -eq 3 ] && REF_APP=$3
fi

KC_NAME=${KS_RELEASE_KEYCHAIN:-ks-release}
case "$KC_NAME" in
  */*) KC_PATH=$KC_NAME ;;
  *.keychain-db|*.keychain) KC_PATH="$HOME/Library/Keychains/$KC_NAME" ;;
  *) KC_PATH="$HOME/Library/Keychains/${KC_NAME}.keychain-db" ;;
esac

[ -f "$P12" ] || { echo "error: .p12 file not found: $P12" >&2; exit 1; }
[ -f "$PW_ENC" ] || { echo "error: encrypted password file not found: $PW_ENC" >&2; exit 1; }
[ -d "$REF_APP/Contents" ] || { echo "error: reference app bundle not found: $REF_APP" >&2; exit 1; }
[ ! -e "$KC_PATH" ] || {
  echo "error: keychain already exists: $KC_PATH" >&2
  echo "Back it up or remove it manually before re-running this script." >&2
  exit 1
}
[ -r /dev/tty ] || { echo "error: run this script interactively in Terminal (/dev/tty required)." >&2; exit 1; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/ks-setup-kc-XXXXXX")
ORIG_LIST_FILE="$TMP/orig-keychains.list"
CREATED_KC=0
RESTORE_LIST=0
BACKUP_PASS=""
P12_PW=""
KC_PW=""
KC_PW2=""

cleanup() {
  rc=$?
  stty echo < /dev/tty 2>/dev/null || true
  unset BACKUP_PASS P12_PW KC_PW KC_PW2 2>/dev/null || true
  if [ "$RESTORE_LIST" = "1" ] && [ -f "$ORIG_LIST_FILE" ]; then
    set --
    while IFS= read -r line; do
      [ -n "$line" ] && set -- "$@" "$line"
    done < "$ORIG_LIST_FILE"
    if [ "$#" -gt 0 ]; then
      security list-keychains -d user -s "$@" >/dev/null 2>&1 || true
    fi
  fi
  if [ "$CREATED_KC" = "1" ]; then
    if [ "$rc" -ne 0 ]; then
      security delete-keychain "$KC_PATH" >/dev/null 2>&1 || rm -f "$KC_PATH"
    else
      security lock-keychain "$KC_PATH" >/dev/null 2>&1 || true
    fi
  fi
  rm -rf "$TMP"
  exit "$rc"
}
trap cleanup EXIT INT TERM

prompt_hidden() {
  prompt=$1
  printf '%s' "$prompt" > /dev/tty
  stty -echo < /dev/tty
  IFS= read -r reply < /dev/tty
  stty echo < /dev/tty
  printf '\n' > /dev/tty
  printf '%s' "$reply"
}

norm_hex() {
  printf '%s' "$1" | tr -d ':\r\n[:space:]' | tr 'A-F' 'a-f'
}

sec_quote() {
  # Escape backslash and double-quote over stdin (never in argv).
  printf '"%s"' "$(printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g')"
}

sec_i() {
  cmd_line=$1
  : > "$TMP/sec.out"
  : > "$TMP/sec.err"
  if ! printf '%s\n' "$cmd_line" | security -i >"$TMP/sec.out" 2>"$TMP/sec.err"; then
    rm -f "$TMP/sec.out" "$TMP/sec.err"
    return 1
  fi
  if grep -qE '^security:' "$TMP/sec.err" 2>/dev/null; then
    rm -f "$TMP/sec.out" "$TMP/sec.err"
    return 1
  fi
  rm -f "$TMP/sec.out" "$TMP/sec.err"
  return 0
}

BACKUP_PASS=$(prompt_hidden "Enter the backup PASSPHRASE (decrypts .password.enc): ")
if [ -z "$BACKUP_PASS" ]; then
  echo "error: backup passphrase must not be empty." >&2
  exit 1
fi

# Decrypt the .p12 password strictly in memory through a pipe (never written to a file).
if ! P12_PW=$(printf '%s\n' "$BACKUP_PASS" | "$OPENSSL" enc -d -aes-256-cbc -pbkdf2 -pass stdin -in "$PW_ENC" 2>/dev/null); then
  unset BACKUP_PASS
  echo "error: failed to decrypt $PW_ENC (wrong passphrase or damaged backup)." >&2
  exit 1
fi
unset BACKUP_PASS
P12_PW=$(printf '%s' "$P12_PW" | tr -d '\r\n')
if [ -z "$P12_PW" ]; then
  echo "error: decrypted .p12 password is empty (wrong passphrase or damaged backup)." >&2
  exit 1
fi

KC_PW=$(prompt_hidden "Create a password for keychain '$KC_NAME': ")
KC_PW2=$(prompt_hidden "Confirm password for keychain '$KC_NAME': ")
if [ -z "$KC_PW" ]; then
  echo "error: keychain password must not be empty." >&2
  exit 1
fi
if [ "$KC_PW" != "$KC_PW2" ]; then
  echo "error: keychain passwords do not match." >&2
  exit 1
fi
unset KC_PW2

# Save current user keychain search list before creating the new keychain.
security list-keychains -d user | sed 's/^[[:space:]]*"\{0,1\}//; s/"\{0,1\}[[:space:]]*$//' > "$ORIG_LIST_FILE"
RESTORE_LIST=1

Q_KC_PATH=$(sec_quote "$KC_PATH")
Q_KC_PW=$(sec_quote "$KC_PW")
Q_P12=$(sec_quote "$P12")
Q_P12_PW=$(sec_quote "$P12_PW")

# Create, configure lock-on-sleep + 15 min timeout, and unlock via stdin only.
if ! sec_i "create-keychain -p $Q_KC_PW $Q_KC_PATH"; then
  echo "error: failed to create keychain $KC_PATH." >&2
  exit 1
fi
CREATED_KC=1
security set-keychain-settings -lut 900 "$KC_PATH"
if ! sec_i "unlock-keychain -p $Q_KC_PW $Q_KC_PATH"; then
  echo "error: failed to unlock keychain $KC_PATH." >&2
  exit 1
fi

# Import .p12 allowing only /usr/bin/codesign without prompt (password sent via stdin only).
if ! sec_i "import $Q_P12 -k $Q_KC_PATH -P $Q_P12_PW -f pkcs12 -T /usr/bin/codesign"; then
  unset P12_PW Q_P12_PW
  echo "error: failed to import .p12 (wrong password or damaged file)." >&2
  exit 1
fi
unset P12_PW Q_P12_PW

# Set partition list so codesign can read the key without a GUI dialog (password via stdin only).
if ! sec_i "set-key-partition-list -S apple-tool:,apple:,codesign: -s -k $Q_KC_PW $Q_KC_PATH"; then
  unset KC_PW Q_KC_PW
  echo "error: set-key-partition-list failed." >&2
  exit 1
fi
unset KC_PW Q_KC_PW

# Verify exactly one code-signing identity is inside the keychain.
IDS=$(security find-identity -p codesigning "$KC_PATH" | awk '$1 ~ /^[0-9]+\)$/ { print $2 }')
ID_COUNT=$(printf '%s\n' "$IDS" | grep -c '^[0-9A-Fa-f]\{40\}$' || true)
if [ "$ID_COUNT" -ne 1 ]; then
  echo "error: expected exactly 1 code-signing identity in $KC_PATH, found $ID_COUNT." >&2
  exit 1
fi
SHA1=$(norm_hex "$IDS")

# Extract the leaf certificate matching SHA1 from the new keychain.
ALL_PEMS="$TMP/all.pem"
security find-certificate -a -p "$KC_PATH" > "$ALL_PEMS"
MATCH_PEM="$TMP/leaf.pem"
awk -v out_dir="$TMP/certs" '
  BEGIN { system("mkdir -p " out_dir); n = 0; in_cert = 0 }
  /-----BEGIN CERTIFICATE-----/ { n++; in_cert = 1; f = out_dir "/c" n ".pem" }
  in_cert { print > f }
  /-----END CERTIFICATE-----/ { in_cert = 0; close(f) }
' "$ALL_PEMS"

FOUND=0
for cert_file in "$TMP"/certs/c*.pem; do
  [ -f "$cert_file" ] || continue
  c_sha1=$("$OPENSSL" x509 -in "$cert_file" -noout -fingerprint -sha1 | sed 's/^.*=//')
  c_sha1=$(norm_hex "$c_sha1")
  if [ "$c_sha1" = "$SHA1" ]; then
    cp "$cert_file" "$MATCH_PEM"
    FOUND=1
    break
  fi
done
if [ "$FOUND" -ne 1 ]; then
  echo "error: could not extract certificate matching SHA-1 $SHA1 from $KC_PATH." >&2
  exit 1
fi

KC_SHA256=$("$OPENSSL" x509 -in "$MATCH_PEM" -noout -fingerprint -sha256 | sed 's/^.*=//')
KC_SHA256=$(norm_hex "$KC_SHA256")

# Extract leaf certificate SHA-256 from reference installed app and require an exact match.
REF_PREFIX="$TMP/ref-cert"
codesign -d "--extract-certificates=$REF_PREFIX" "$REF_APP" >/dev/null 2>&1
[ -f "${REF_PREFIX}0" ] || { echo "error: no signing certificate found in $REF_APP." >&2; exit 1; }
APP_SHA256=$("$OPENSSL" x509 -inform DER -in "${REF_PREFIX}0" -noout -fingerprint -sha256 | sed 's/^.*=//')
APP_SHA256=$(norm_hex "$APP_SHA256")

if [ "$KC_SHA256" != "$APP_SHA256" ]; then
  echo "error: certificate SHA-256 mismatch!" >&2
  echo "  keychain:  $KC_SHA256" >&2
  echo "  installed: $APP_SHA256 ($REF_APP)" >&2
  echo "Refusing to trust or keep mismatched certificate." >&2
  exit 1
fi

# Trust for code signing ONLY (never SSL or general trust).
security add-trusted-cert -r trustRoot -p codeSign -k "$KC_PATH" "$MATCH_PEM"

# Put keychain first temporarily to verify codesign validity; cleanup restores & locks it.
set -- "$KC_PATH"
while IFS= read -r line; do
  [ -n "$line" ] && [ "$line" != "$KC_PATH" ] && set -- "$@" "$line"
done < "$ORIG_LIST_FILE"
security list-keychains -d user -s "$@"

if ! security find-identity -v -p codesigning "$KC_PATH" | grep -iq "$SHA1"; then
  echo "error: certificate was imported and trusted for codeSign, but is not valid for codesigning." >&2
  exit 1
fi

echo "Release keychain configured: $KC_PATH"
echo "  SHA-1:   $SHA1"
echo "  SHA-256: $KC_SHA256 (matches $REF_APP)"
echo "  Trust:   codeSign only"
echo "  State:   locked and removed from default keychain search list"
