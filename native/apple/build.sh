#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
mkdir -p "$CARGO_TARGET_DIR"
out=$(mktemp -d "$CARGO_TARGET_DIR/scale-ios.XXXXXXXX")
mkdir "$out/device" "$out/simulator"
for triple in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
  rustup target add "$triple"
  cargo rustc --locked --release --features embedded --lib --target "$triple" --crate-type staticlib
done
cp "$CARGO_TARGET_DIR/aarch64-apple-ios/release/libdatasystem_team.a" "$out/device/libScaleCore.a"
xcrun lipo -create "$CARGO_TARGET_DIR/aarch64-apple-ios-sim/release/libdatasystem_team.a" \
  "$CARGO_TARGET_DIR/x86_64-apple-ios/release/libdatasystem_team.a" -output "$out/simulator/libScaleCore.a"
xcodebuild -create-xcframework \
  -library "$out/device/libScaleCore.a" -headers "$PWD/native/include" \
  -library "$out/simulator/libScaleCore.a" -headers "$PWD/native/include" \
  -output "$out/ScaleCore.xcframework"
xcrun --sdk iphoneos swiftc -emit-library -L "$out/device" -lScaleCore -o "$out/ScaleLinkTest.dylib" -sdk "$(xcrun --sdk iphoneos --show-sdk-path)" \
  -target arm64-apple-ios15.0 -I native/include native/apple/ScaleDatabase.swift
cp native/apple/ScaleDatabase.swift "$out/"
echo "$out"
