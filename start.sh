#!/usr/bin/env bash
# Build Lithium in release mode and launch it. Extra arguments go to the
# `lithium` binary, e.g. `./start.sh --fly 0,0,-50 --exit-after 20 --bench`.
# Installs rustup if cargo is missing. Linux and macOS; Windows: start.ps1.
set -euo pipefail
cd "$(dirname "$0")"

if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck source=/dev/null
    . "$HOME/.cargo/env"
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "cargo not found: installing the Rust toolchain with rustup..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    # shellcheck source=/dev/null
    . "$HOME/.cargo/env"
fi

cargo build --release
exec cargo run --release -p lithium-app -- "$@"
