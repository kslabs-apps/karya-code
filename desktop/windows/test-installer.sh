#!/bin/sh
# Installs the installer without questions (this user only, no administrator), looks at what it made,
# runs the self-test of the installed copy (a DEV build only: a production app has none), uninstalls,
# and checks that it is gone. Runs in Git Bash, on a CI computer only.
#
#   desktop/windows/test-installer.sh <file.msi> "Karya Code" | "Karya Code DEV" self-test
set -eu
# With its full path: the folder changes below, and msiexec has its own idea of the current one.
MSI=$(cygpath -aw "${1:?installer}")
NAME=${2:?product name}
SELFTEST=${3:-}
cd "$(dirname "$0")/../.."
[ "${CI:-}" = true ] || { echo "only on a CI computer: this installs and removes $NAME" >&2; exit 2; }
DIR="$(cygpath -u "$LOCALAPPDATA")/$NAME"
LINK="$(cygpath -u "$APPDATA")/Microsoft/Windows/Start Menu/Programs/$NAME.lnk"
LOG="$RUNNER_TEMP/ks-code-msi.log"
msi() {
  MSYS2_ARG_CONV_EXCL="*" msiexec "$1" "$MSI" /qn /norestart "/l*v" "$(cygpath -w "$LOG")" ||
    { echo "::error::msiexec $1 ended with $? (the last 8 bits; the log has the whole number)"; iconv -f UTF-16LE -t UTF-8 "$LOG" | tail -60; exit 1; }
}
msi /i
for f in "$DIR/ks-code.exe" "$DIR/LICENSE.txt" "$DIR/THIRD-PARTY-LICENSES.txt" "$LINK"; do
  [ -s "$f" ] || { echo "::error::not installed: $f"; exit 1; }
done
echo "installed: $DIR"
if [ -n "$SELFTEST" ]; then
  KS_CODE_SELFTEST_SHOW=1 node node_modules/ks-utility/typescript/tools/run-selftest.mjs "$DIR/ks-code.exe" \
    --app ks-code --required selftest-required.json --timeout 180
fi
msi /x
for f in "$DIR" "$LINK"; do
  [ ! -e "$f" ] || { echo "::error::left behind: $f"; exit 1; }
done
echo "uninstalled"
