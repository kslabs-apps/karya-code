#!/usr/bin/env bash
# The one local check before every push (the suite's specs/dev-loop.md, "Closing the waiting
# gaps"): runs here what CI runs, for the platforms this round touched, so CI only confirms on
# clean machines. Push only when this passes, and say so in the round's report.
#
#   scripts/prepush.sh              the platforms touched since the upstream branch (or origin/main)
#   scripts/prepush.sh --all        every platform
#   scripts/prepush.sh --list       what would run, without running it
#   scripts/prepush.sh <base-ref>   touched since that ref
#
# This is ks-utility's template: an app copies it to scripts/prepush.sh and keeps its own
# settings in scripts/prepush.config.sh (sourced if present), so a new template version is a plain
# copy. The defaults suit the suite's apps; the config may set the variables below and may define
# a function `prepush_extra` for anything else (it runs last, when anything ran).
#   KOTLIN_PATHS, TAURI_PATHS, TS_PATHS      egrep patterns of the changed files that touch each area
#   KOTLIN_CMDS, TAURI_CMDS, TS_CMDS         arrays of commands, run in this order from the repo root
# Nothing here is installed by the template: it uses what the machine and the project have.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)"

# ---- Defaults: a Kotlin app ----
KOTLIN_PATHS='(\.kts?$|^gradle/|^(shared|mobile|desktop|tv)/|^lang/|(^|/)(en|hi)\.json$|^ks-utility$)'
KOTLIN_CMDS=(
  "./gradlew --console=plain test lint"
  "node ks-utility/typescript/tools/lang.mjs check"
)
# ---- Defaults: a Tauri app (Rust and a web UI), both extension builds ----
TAURI_PATHS='(^src-tauri/|^src/|^extension/|^lang/|package(-lock)?\.json$)'
TAURI_CMDS=(
  "cargo test --manifest-path src-tauri/Cargo.toml"
  "cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings"
  "npm test"
  "npm run build:extension:dev"
  "npm run build:extension:prod"
)
# ---- Defaults: TypeScript only ----
TS_PATHS='(^typescript/|^lang/|package(-lock)?\.json$)'
TS_CMDS=("npm test")

config="$(dirname "$0")/prepush.config.sh"
# shellcheck source=/dev/null
[ ! -f "$config" ] || source "$config"

all=false list=false base=""
for a in "$@"; do
  case "$a" in
    --all) all=true ;;
    --list) list=true ;;
    -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
    *) base="$a" ;;
  esac
done
if [ -z "$base" ]; then
  base="$(git rev-parse --abbrev-ref --symbolic-full-name '@{upstream}' 2>/dev/null || true)"
  [ -n "$base" ] || base="origin/main"
fi

# What this round touched: commits not yet on the base, staged and unstaged changes, new files.
changed="$( { git diff --name-only "$base"...HEAD 2>/dev/null; git diff --name-only HEAD; git ls-files --others --exclude-standard; } | sort -u )"
touches() { $all || printf '%s\n' "$changed" | grep -Eq "$1"; }

areas=()
touches "${KOTLIN_PATHS:-^$}" && [ "${#KOTLIN_CMDS[@]}" -gt 0 ] && areas+=(KOTLIN)
touches "${TAURI_PATHS:-^$}" && [ "${#TAURI_CMDS[@]}" -gt 0 ] && areas+=(TAURI)
touches "${TS_PATHS:-^$}" && [ "${#TS_CMDS[@]}" -gt 0 ] && areas+=(TS)

if [ "${#areas[@]}" = 0 ]; then
  echo "prepush: nothing to check (no touched platform since $base)."
  exit 0
fi

failed=()
run() { # area name, then commands from the array of that name
  local area="$1" cmds="$1_CMDS[@]" cmd start
  for cmd in "${!cmds}"; do
    echo "prepush [$area] \$ $cmd"
    $list && continue
    start=$SECONDS
    if bash -c "$cmd"; then echo "prepush [$area] ok ($((SECONDS - start)) s)"; else failed+=("[$area] $cmd"); fi
  done
}
begin=$SECONDS
for a in "${areas[@]}"; do run "$a"; done
if ! $list && declare -F prepush_extra > /dev/null; then prepush_extra || failed+=("prepush_extra"); fi
$list && exit 0

if [ "${#failed[@]}" -gt 0 ]; then
  echo "prepush: FAILED after $((SECONDS - begin)) s:"
  printf '  %s\n' "${failed[@]}"
  exit 1
fi
echo "prepush: all passed ($((SECONDS - begin)) s) for ${areas[*]}. Push once, with the round's commits together."
