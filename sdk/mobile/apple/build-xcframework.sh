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

# Some Rust archives carry newer LLVM bitcode than Xcode's lipo can read.
# The target machine-code objects already contain everything used by iOS.
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    archive="$CARGO_TARGET_DIR/$target/release/libnovovm_uca_sdk.a"
    if xcrun --find bitcode_strip >/dev/null 2>&1; then
        xcrun bitcode_strip "$archive" -r -o "$out/libnovovm_uca_sdk-$target.a"
    elif command -v llvm-objcopy >/dev/null 2>&1; then
        llvm-objcopy --remove-section=__LLVM,__bitcode --remove-section=__LLVM,__cmdline \
            "$archive" "$out/libnovovm_uca_sdk-$target.a"
    else
        cp "$archive" "$out/libnovovm_uca_sdk-$target.a"
    fi
done

xcrun lipo -create \
    "$out/libnovovm_uca_sdk-aarch64-apple-ios-sim.a" \
    "$out/libnovovm_uca_sdk-x86_64-apple-ios.a" \
    -output "$out/libnovovm_uca_sdk-simulator.a"
xcodebuild -create-xcframework \
    -library "$out/libnovovm_uca_sdk-aarch64-apple-ios.a" -headers "$sdk/include" \
    -library "$out/libnovovm_uca_sdk-simulator.a" -headers "$sdk/include" \
    -output "$product"
cp "$sdk/apple/NOVOVMUca.swift" "$out/NOVOVMUca.swift"
