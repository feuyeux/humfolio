#!/bin/bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)

# Allow direct invocation (e.g. `sh scripts/macos/run.sh`) as well as Cargo's target runner.
if [ $# -eq 0 ]; then
    cd "$here/../.."
    exec cargo run --release -p humfolio-desktop --bin humfolio-desktop
fi

# Cargo also invokes its target runner for tests, benches and other binaries.
if [ "${1##*/}" != "humfolio-desktop" ]; then
    exec "$@"
fi

binary=$1
shift
profile=$(cd "$(dirname "$binary")" && pwd)
app="$profile/Humfolio.app"
macos="$app/Contents/MacOS"

# Sign copies, never Cargo's hard-linked build artifacts.
mkdir -p "$macos"
/usr/bin/install -m 644 "$here/Info.plist" "$app/Contents/Info.plist"
/usr/bin/install -m 755 "$binary" "$macos/humfolio-desktop"
if [ -x "$profile/humfolio_infer_worker" ]; then
    /usr/bin/install -m 755 "$profile/humfolio_infer_worker" "$macos/humfolio_infer_worker"
    /usr/bin/codesign --force --sign - "$macos/humfolio_infer_worker"
else
    rm -f "$macos/humfolio_infer_worker"
fi
/usr/bin/codesign --force --sign - --options runtime \
    --entitlements "$here/Humfolio.entitlements" "$app"
/usr/bin/codesign --verify --strict --deep "$app"

if [ "${HUMFOLIO_BUNDLE_ONLY:-0}" = "1" ]; then
    exit 0
fi

# Executing Contents/MacOS directly would still inherit the terminal's TCC identity.
if [ $# -gt 0 ]; then
    exec /usr/bin/open -W "$app" --args "$@"
else
    exec /usr/bin/open -W "$app"
fi
