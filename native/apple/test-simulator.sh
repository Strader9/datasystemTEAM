#!/bin/sh
# Compile and run a test executable only. No App bundle or archive.
set -eu
cd "$(dirname "$0")/../.."
case "$(uname -m)" in
  arm64) triple=aarch64-apple-ios-sim; arch=arm64 ;;
  x86_64) triple=x86_64-apple-ios; arch=x86_64 ;;
  *) echo "Unsupported simulator host" >&2; exit 1 ;;
esac
rustup target add "$triple"
cargo rustc --locked --features embedded --lib --target "$triple" --crate-type staticlib
dest="${CARGO_TARGET_DIR:-$PWD/target}/$triple/debug"
sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
xcrun --sdk iphonesimulator swiftc -parse-as-library -sdk "$sdk" \
  -target "$arch-apple-ios15.0-simulator" -I native/include \
  native/apple/ScaleDatabase.swift native/apple/Smoke.swift \
  "$dest/libdatasystem_team.a" -o "$dest/scale-simulator-test"
# Only select an available iPhone; never erase simulators or change a real device.
udid=$(xcrun simctl list devices available -j | python3 -c '
import json, sys
devices=json.load(sys.stdin)["devices"]
phones=[d for runtime, entries in devices.items() if ".iOS-" in runtime
        for d in entries if d["name"].startswith("iPhone")]
if not phones:
    sys.exit("No available iPhone simulator")
print(min(phones, key=lambda d:d["state"]!="Booted")["udid"])
')
xcrun simctl bootstatus "$udid" -b
xcrun simctl spawn "$udid" "$dest/scale-simulator-test"
