#!/usr/bin/env bash
set -euo pipefail

# Humfolio Offline Release & Supply-Chain Audit Script (WP-11 / 02 §9)
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

echo "=== 1. Toolchain & Lockfile Check ==="
rustc --version
cargo --version
test -f Cargo.lock || { echo "ERROR: Cargo.lock missing"; exit 1; }

echo "=== 2. Workspace Automated Tests & Strict Clippy ==="
cargo test --workspace
cargo check -p humfolio-infer --features onnx-tract
cargo clippy --workspace --all-targets -- -D warnings

echo "=== 3. Core Zero-Platform Purity Audit (02 §1.3) ==="
cargo tree -p humfolio-core

echo "=== 4. Release Build & Dynamic Library Audit (02 §9) ==="
cargo build --release -p humfolio-desktop --bin humfolio-desktop
cargo build --release -p humfolio-infer --bin humfolio_infer_worker
BIN="target/release/humfolio-desktop"
ls -lh "$BIN" target/release/humfolio_infer_worker

case "$(uname -s)" in
  Darwin)
    echo "--- macOS otool -L ---"
    otool -L "$BIN"
    if otool -L "$BIN" | grep -E '/opt/homebrew|/usr/local' >/dev/null; then
      echo "ERROR: non-system dynamic library detected in release binary!"
      exit 1
    fi
    ;;
  Linux)
    echo "--- Linux readelf -d ---"
    readelf -d "$BIN" | grep NEEDED || true
    ;;
  *)
    echo "NOTE: On Windows MSVC run: dumpbin /DEPENDENTS target\\release\\humfolio-desktop.exe"
    ;;
esac

echo "=== 5. WP-03 Visible-Window SVG Benchmark ==="
cargo run --release -p humfolio-desktop --bin wp03_bench

echo "=== AUDIT PASSED ==="
