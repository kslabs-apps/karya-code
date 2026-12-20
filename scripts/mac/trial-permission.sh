#!/bin/sh
# The trial of specs/karya-computer.md: which app does macOS give the permission to control other apps to, the one that
# starts a program or the program? Two small apps and a plain program in ~/Applications/aiDevTest/karya-trial.
# They only look whether they have the permission. Nothing here asks for it, and the person gives it by hand.
#
#   scripts/mac/trial-permission.sh prepare   makes them, signed ad hoc; starts nothing
#   scripts/mac/trial-permission.sh check     starts them once, without a window, and says what they found
#   scripts/mac/trial-permission.sh remove    deletes them
#
# KS_TRIAL_IN: another folder to make them in, only to test "prepare".
set -eu
IN=${KS_TRIAL_IN:-$HOME/Applications/aiDevTest}
cd "$(dirname "$0")/../.."
case "$IN" in /Applications*|/System*|/Library*|/) echo "never in $IN" >&2; exit 1 ;; /*) ;; *) echo "a whole path, not $IN" >&2; exit 1 ;; esac
PLACE=$IN/karya-trial
for link in "$HOME/Applications" "$IN" "$PLACE"; do
  [ ! -L "$link" ] || { echo "$link is a link; nothing was done" >&2; exit 1; }
done

app() { # role, name
  APP="$PLACE/Karya Trial $2 DEV.app"
  mkdir -p "$APP/Contents/MacOS"
  cp "$PROGRAM" "$APP/Contents/MacOS/$1"
  cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Karya Trial $2 DEV</string>
  <key>CFBundleIdentifier</key><string>com.ks.code.trial-$1.dev</string>
  <key>CFBundleExecutable</key><string>$1</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
</dict></plist>
PLIST
  plutil -lint -s "$APP/Contents/Info.plist"
  scripts/mac/sign-app.sh "$APP"
}

case "${1:-}" in
  prepare)
    [ ! -e "$PLACE" ] || { echo "$PLACE is already there: use remove first" >&2; exit 1; }
    cargo build --locked --release -p ks-code-computer --example whose_permission
    PROGRAM=${CARGO_TARGET_DIR:-target}/release/examples/whose_permission
    mkdir -p "$PLACE"
    app parent Parent
    app computer Computer
    cp "$PROGRAM" "$PLACE/child"
    codesign --force --sign - "$PLACE/child"
    echo "ready: $PLACE"
    ;;
  check)
    [ -x "$PLACE/child" ] || { echo "use prepare first" >&2; exit 1; }
    for role in parent child computer; do rm -f "$PLACE/$role.txt"; done
    open -g -j -n "$PLACE/Karya Trial Parent DEV.app"
    n=0
    until [ -s "$PLACE/parent.txt" ] && [ -s "$PLACE/child.txt" ] && [ -s "$PLACE/computer.txt" ]; do
      n=$((n + 1))
      [ "$n" -lt 150 ] || { echo "they did not all answer within 15 seconds" >&2; exit 1; }
      sleep 0.1
    done
    P=$(cat "$PLACE/parent.txt") C=$(cat "$PLACE/child.txt") A=$(cat "$PLACE/computer.txt")
    echo "Has the permission:"
    echo "  Parent, which stands for Karya Code:              $P"
    echo "  the plain program that Parent started:            $C"
    echo "  Computer, an app of its own, started by macOS:    $A"
    case "$P $C $A" in
      "no no no") echo "Nobody has it: that is right before the first step in System Settings." ;;
      "yes yes no") echo "RESULT: a program gets what Karya Code has. karya-computer has to be an app of its own." ;;
      "yes no no") echo "RESULT: a plain program does not get what Karya Code has." ;;
      "no no yes") echo "RESULT: an app of its own has its own permission, and Karya Code gets nothing from it." ;;
      *) echo "RESULT: not expected. Please send these three lines." ;;
    esac
    ;;
  remove)
    [ -e "$PLACE" ] || { echo "nothing is there"; exit 0; }
    for name in "Karya Trial Parent DEV.app" "Karya Trial Computer DEV.app"; do
      [ ! -L "$PLACE/$name" ] || { echo "$name is a link; nothing was deleted" >&2; exit 1; }
      rm -rf -- "${PLACE:?}/$name"
    done
    for name in child parent.txt child.txt computer.txt; do rm -f -- "$PLACE/$name"; done
    # Only an empty folder goes: anything else in it is not ours.
    rmdir "$PLACE"
    echo "removed: $PLACE"
    ;;
  *) sed -n '2,11s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
