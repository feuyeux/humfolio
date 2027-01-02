#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET="aarch64-apple-ios-sim"
BUNDLE_ID="com.humfolio.ios"
PROFILE="debug"
CARGO_FLAGS=()
DEVICE_UDID=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release)
      PROFILE="release"
      CARGO_FLAGS+=(--release)
      shift
      ;;
    --device)
      DEVICE_UDID="${2:-}"
      shift 2
      ;;
    *)
      echo "Usage: $0 [--release] [--device <SIMULATOR_UDID>]" >&2
      exit 2
      ;;
  esac
done

cd "$ROOT"

echo "[1/4] Building humfolio-desktop for $TARGET ($PROFILE)..."
if [[ "$PROFILE" == "release" ]]; then
  cargo build --target "$TARGET" --release -p humfolio-desktop --bin humfolio-desktop
else
  cargo build --target "$TARGET" -p humfolio-desktop --bin humfolio-desktop
fi

BIN_PATH="$ROOT/target/$TARGET/$PROFILE/humfolio-desktop"
APP_DIR="$ROOT/target/$TARGET/$PROFILE/Humfolio.app"

echo "[2/4] Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR"
cp "$BIN_PATH" "$APP_DIR/humfolio-desktop"
cp "$ROOT/scripts/ios/Info.plist" "$APP_DIR/Info.plist"
codesign --force --sign - "$APP_DIR"

if [[ -z "$DEVICE_UDID" ]]; then
  DEVICE_UDID="$(xcrun simctl list devices available -j | python3 -c '
import json, sys
data = json.load(sys.stdin)
# Prefer the dedicated reusable simulator first
for runtime, devs in data.get("devices", {}).items():
    if "iOS" not in runtime:
        continue
    for d in devs:
        if d.get("isAvailable") and d.get("name") == "iphone17pro_singeobezyana":
            print(d["udid"]); sys.exit(0)
# Otherwise reuse an already booted iPhone simulator
for devs in data.get("devices", {}).values():
    for d in devs:
        if d.get("state") == "Booted" and "iPhone" in d.get("name", ""):
            print(d["udid"]); sys.exit(0)
# Fallback to latest available iPhone Pro model
preferred = ["iPhone 17 Pro", "iPhone 16 Pro", "iPhone 17", "iPhone 16"]
candidates = []
for runtime, devs in data.get("devices", {}).items():
    if "iOS" not in runtime:
        continue
    for d in devs:
        if d.get("isAvailable") and "iPhone" in d.get("name", ""):
            candidates.append((runtime, d["name"], d["udid"]))
for pref in preferred:
    for runtime, name, udid in sorted(candidates, reverse=True):
        if name == pref:
            print(udid); sys.exit(0)
if candidates:
    print(sorted(candidates, reverse=True)[0][2])
')"
fi

if [[ -z "$DEVICE_UDID" ]]; then
  echo "No available iPhone simulator found." >&2
  exit 1
fi

echo "[3/4] Booting simulator $DEVICE_UDID..."
xcrun simctl boot "$DEVICE_UDID" 2>/dev/null || true
xcrun simctl bootstatus "$DEVICE_UDID" -b

# Show Simulator GUI if installed
if [[ -d "/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app" ]]; then
  open -a "/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app"
elif [[ -d "/Applications/Xcode.app/Contents/Applications/DeviceHub.app" ]]; then
  open -a "/Applications/Xcode.app/Contents/Applications/DeviceHub.app"
fi

echo "[4/4] Installing and launching $BUNDLE_ID..."
xcrun simctl terminate "$DEVICE_UDID" "$BUNDLE_ID" 2>/dev/null || true
xcrun simctl install "$DEVICE_UDID" "$APP_DIR"
xcrun simctl launch "$DEVICE_UDID" "$BUNDLE_ID"
echo "Humfolio launched on simulator $DEVICE_UDID ($BUNDLE_ID)."
