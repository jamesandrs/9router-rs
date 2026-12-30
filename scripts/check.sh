#!/usr/bin/env bash
# Full local gate: the same checks CI runs, plus the docs size
# guard and the binary smoke. Usage: scripts/check.sh
set -euo pipefail
cd "$(dirname "$0")/.."

# Docs stay final-state (see docs/PORTING.md rules); fail fast
# before the expensive checks if they regrow into diaries.
bash scripts/release-check.sh

cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
if command -v cargo-nextest >/dev/null 2>&1; then
  cargo nextest run --locked
else
  cargo test --locked
fi
if command -v cargo-deny >/dev/null 2>&1; then
  cargo deny check
fi
cargo build --release --locked
./target/release/9router-rs doctor
echo "check: ok"
