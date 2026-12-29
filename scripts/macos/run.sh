#!/bin/bash
set -euo pipefail

# Cargo also invokes its target runner for tests, benches and other binaries.
if [[ ${1##*/} != humfolio-desktop ]]; then
    exec "$@"
fi

binary=$1
shift
here=$(cd "$(dirname "$0")" && pwd)
profile=$(cd "$(dirname "$binary")" && pwd)
app="$profile/Humfolio.app"
macos="$app/Contents/MacOS"

# Sign copies, never Cargo's hard-linked build artifacts.
mkdir -p "$macos"
/usr/bin/install -m 644 "$here/Info.plist" "$app/Contents/Info.plist"
/usr/bin/install -m 755 "$binary" "$macos/humfolio-desktop"
if [[ -x "$profile/humfolio_infer_worker" ]]; then
    /usr/bin/install -m 755 "$profile/humfolio_infer_worker" "$macos/humfolio_infer_worker"
    /usr/bin/codesign --force --sign - "$macos/humfolio_infer_worker"
else
    rm -f "$macos/humfolio_infer_worker"
fi
/usr/bin/codesign --force --sign - --options runtime \
    --entitlements "$here/Humfolio.entitlements" "$app"
/usr/bin/codesign --verify --strict --deep "$app"

if [[ ${HUMFOLIO_BUNDLE_ONLY:-0} == 1 ]]; then
    exit 0
fi

# Executing Contents/MacOS directly would still inherit the terminal's TCC identity.
exec /usr/bin/open -W "$app" --args "$@"
