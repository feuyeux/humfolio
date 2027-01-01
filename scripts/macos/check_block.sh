#!/bin/bash
set -euo pipefail
mkdir -p target/block-probe
rustc --crate-name block --crate-type lib vendor/block/src/lib.rs -o target/block-probe/libblock.rlib
rustc --edition 2021 scripts/macos/block_probe.rs --extern block=target/block-probe/libblock.rlib -o target/block-probe/check
target/block-probe/check
