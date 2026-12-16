#!/usr/bin/env bash
# Build every MC0.2 harness into <work-dir>, outside the repository and the Omnia workspace.
# Needs: git, a C compiler, Node.js with npm, rustup (the repository's pinned toolchain).
# Usage: bash build.sh <work-dir>
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mkdir -p "${1:?work dir}" && cd "$1" && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

python3 -I "$HERE/probes/gen_probes.py"
(cd "$HERE/harness/avr8js" && npm ci --ignore-scripts --no-audit --no-fund >/dev/null)
bash "$HERE/harness/simavr/build.sh" "$WORK" >/dev/null
CARGO_TARGET_DIR="$WORK/rust-target" cargo build --release --locked \
  --manifest-path "$HERE/harness/rust/Cargo.toml" 2>&1 | tail -1
echo "built into $WORK"
