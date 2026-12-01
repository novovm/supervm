#!/usr/bin/env bash
set -euo pipefail

sdk="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: bash apple/build-xcframework.sh OUTPUT_DIRECTORY}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
product="$out/NOVOVMUcaNative.xcframework"
if [[ -e "$product" ]]; then
    printf 'Choose an output directory without an existing XCFramework.\n' >&2
    exit 1
fi
export CARGO_TARGET_DIR="$out/cargo"
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-14.0}"
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    case "$target" in
        aarch64-apple-ios) platform=iphoneos ;;
        *) platform=iphonesimulator ;;
    esac
    SDKROOT="$(xcrun --sdk "$platform" --show-sdk-path)" \
        cargo +1.100.1 rustc --locked --release --manifest-path "$sdk/Cargo.toml" \
            --target "$target" --lib --crate-type staticlib
done

xcrun lipo -create \
    "$CARGO_TARGET_DIR/aarch64-apple-ios-sim/release/libnovovm_uca_sdk.a" \
    "$CARGO_TARGET_DIR/x86_64-apple-ios/release/libnovovm_uca_sdk.a" \
    -output "$out/libnovovm_uca_sdk-simulator.a"
xcodebuild -create-xcframework \
    -library "$CARGO_TARGET_DIR/aarch64-apple-ios/release/libnovovm_uca_sdk.a" -headers "$sdk/include" \
    -library "$out/libnovovm_uca_sdk-simulator.a" -headers "$sdk/include" \
    -output "$product"
cp "$sdk/apple/NOVOVMUca.swift" "$out/NOVOVMUca.swift"
