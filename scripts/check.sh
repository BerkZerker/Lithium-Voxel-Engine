#!/usr/bin/env bash
# Local verification check (docs/STANDARDS.md): fmt, clippy, workspace tests,
# and a load of the default pack (crates/lithium-content/pack).
set -euo pipefail
cd "$(dirname "$0")/.."

echo "== fmt"
cargo fmt --all -- --check
echo "== clippy"
cargo clippy --workspace --all-targets -- -D warnings
echo "== tests"
cargo test --workspace
echo "== default pack loads"
cargo test -p lithium-content the_builtin_pack_is_the_default_directory
echo "check.sh: all passed"
