# This app's settings for scripts/prepush.sh (the template is ks-utility's): what ci.yml runs, here on
# macOS, since no push waits for a hosted Mac.
KOTLIN_PATHS='^$'
KOTLIN_CMDS=()
TS_PATHS='^$'
TS_CMDS=()
TAURI_PATHS='^(src|crates|tests|lang|scripts|desktop|extensions|specs|\.github|\.cargo)/|^(Cargo|package|ks-suite|selftest|build|CHANGELOG)'
TAURI_CMDS=(
  "node node_modules/ks-utility/typescript/tools/suite-check.mjs ."
  "npm run test:lang"
  "npm test"
  "node scripts/licences.mjs check"
  "cargo test --workspace --quiet"
  "cargo test --workspace --quiet --features ks-selftest"
  "cargo clippy --workspace --all-targets --quiet -- -D warnings"
  "cargo clippy --workspace --all-targets --quiet --features ks-selftest -- -D warnings"
  "cargo build --features ks-selftest && node node_modules/ks-utility/typescript/tools/run-selftest.mjs target/debug/ks-code --app ks-code --required selftest-required.json"
)
