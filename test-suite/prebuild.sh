#!/usr/bin/env bash
set -euo pipefail

# Spec 12 §3e / Claude 19:23 (1d): compile both variants + browser + selftest binary BEFORE the
# 20-minute test-round clock starts. Preparation only — runs no tests.
SHA="$(git rev-parse HEAD)"
SHORT="${SHA:0:12}"
REPO_URL="$(git remote get-url origin)"

echo "=== Pre-building Mac (SHA=$SHORT) ==="
cargo test --locked --workspace --no-run --quiet
cargo build --locked -p ks-code-browser --features dev --quiet
cargo test --locked -p ks-code --no-run --quiet --features ks-selftest
cargo test --locked -p ks-code-browser --no-run --quiet --features dev
cargo test --locked -p ks-code-cli --no-run --quiet --features dev
cargo test --locked -p ks-code-core --lib --no-run --quiet --features fake-provider,codex,gemini
cargo build --locked --features ks-selftest --bin ks-code --bin karya-logs --quiet
cargo clippy --locked --workspace --all-targets --quiet -- -D warnings
cargo clippy --locked --workspace --all-targets --features ks-selftest --quiet -- -D warnings
cargo test --locked -p ks-code-core --lib --no-run --quiet
cargo test --locked -p ks-code --lib --features ks-selftest --no-run --quiet
echo "Mac prebuild OK"

echo "=== Pre-building Sumit-PC (SHA=$SHORT) ==="
PS_SCRIPT=$(cat <<EOF
\$ErrorActionPreference = 'Continue'
\$ProgressPreference = 'SilentlyContinue'
\$env:PATH = "\$env:USERPROFILE\.cargo\bin;C:\Program Files\nodejs;C:\Program Files\Git\bin;C:\Program Files\Git\cmd;\$env:PATH"
\$env:CARGO_TARGET_DIR = "C:\ks-windows-test\build\karya-target"
New-Item -ItemType Directory -Force "C:\ks-windows-test\dev", \$env:CARGO_TARGET_DIR | Out-Null
\$d = "C:/ks-windows-test/dev/karya-round-${SHORT}"
if ((Test-Path "\$d/.git") -and ((git -C \$d rev-parse HEAD 2>\$null).Trim() -ne "${SHA}")) {
  Remove-Item -Recurse -Force \$d
}
if (-not (Test-Path "\$d/.git")) {
  git clone --quiet "${REPO_URL}" \$d
  if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
  git -C \$d checkout --quiet "${SHA}"
  if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
}
Set-Location \$d
if (-not (Test-Path "node_modules")) {
  npm ci --silent
  if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
}
cargo test --locked --workspace --no-run --quiet; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo build --locked -p ks-code-browser --features dev --quiet; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo test --locked -p ks-code --no-run --quiet --features ks-selftest; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo test --locked -p ks-code-browser --no-run --quiet --features dev; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo test --locked -p ks-code-cli --no-run --quiet --features dev; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo test --locked -p ks-code-core --lib --no-run --quiet --features fake-provider,codex,gemini; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo build --locked --features ks-selftest --bin ks-code --bin karya-logs --quiet; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo clippy --locked --workspace --all-targets --quiet -- -D warnings; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo clippy --locked --workspace --all-targets --features ks-selftest --quiet -- -D warnings; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo test --locked -p ks-code-core --lib --no-run --quiet; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
cargo test --locked -p ks-code --lib --features ks-selftest --no-run --quiet; if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
Write-Output "Windows prebuild OK"
EOF
)
ENC="$(printf '%s' "$PS_SCRIPT" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n')"
ssh win-test "powershell -NoProfile -NonInteractive -EncodedCommand $ENC"
