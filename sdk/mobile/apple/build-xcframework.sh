#!/usr/bin/env bash
set -euo pipefail

sdk="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: bash apple/build-xcframework.sh OUTPUT_DIRECTORY [uca|novonet|wallet|wallet-cold]}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
component="${2:-uca}"
case "$component" in
    novonet)
        crate=novovm-novonet
        library=libnovovm_novonet
        module=NOVONET
        headers="$sdk/packages/novonet/apple/include"
        swift="$sdk/packages/novonet/apple/$module.swift"
        ;;
    uca)
        crate=novovm-uca-sdk
        library=libnovovm_uca_sdk
        module=NOVOVMUca
        headers="$sdk/include"
        swift="$sdk/apple/$module.swift"
        ;;
    wallet)
        crate=novovm-wallet
        library=libnovovm_wallet
        module=NOVOVMWallet
        headers="$sdk/packages/wallet/apple/include"
        swift="$sdk/packages/wallet/apple/$module.swift"
        ;;
    wallet-cold)
        crate=novovm-wallet-cold
        library=libnovovm_wallet_cold
        module=NOVOVMColdWallet
        headers="$sdk/packages/wallet-cold/apple/include"
        swift="$sdk/packages/wallet-cold/apple/$module.swift"
        ;;
    *)
        printf 'Unknown iOS SDK component: %s\n' "$component" >&2
        exit 1
        ;;
esac
product="$out/${module}Native.xcframework"
if [[ -e "$product" ]]; then
    printf 'Choose an output directory without an existing XCFramework.\n' >&2
    exit 1
fi
export CARGO_TARGET_DIR="${NOVOVM_APPLE_CACHE:-$HOME/Library/Caches/novovm-sdk}/$component"
export CARGO_BUILD_BUILD_DIR="$CARGO_TARGET_DIR"
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-14.0}"
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    case "$target" in
        aarch64-apple-ios) platform=iphoneos ;;
        *) platform=iphonesimulator ;;
    esac
    SDKROOT="$(xcrun --sdk "$platform" --show-sdk-path)" \
        cargo +1.100.1 rustc --locked --release --manifest-path "$sdk/Cargo.toml" \
            --target "$target" --package "$crate" --lib --crate-type staticlib
done

# Some Rust archives carry newer LLVM bitcode than Xcode's lipo can read.
# The target machine-code objects already contain everything used by iOS.
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    archive="$CARGO_TARGET_DIR/$target/release/$library.a"
    if xcrun --find bitcode_strip >/dev/null 2>&1; then
        xcrun bitcode_strip "$archive" -r -o "$out/$library-$target.a"
    elif command -v llvm-objcopy >/dev/null 2>&1; then
        llvm-objcopy --remove-section=__LLVM,__bitcode --remove-section=__LLVM,__cmdline \
            "$archive" "$out/$library-$target.a"
    else
        cp "$archive" "$out/$library-$target.a"
    fi
done

xcrun lipo -create \
    "$out/$library-aarch64-apple-ios-sim.a" \
    "$out/$library-x86_64-apple-ios.a" \
    -output "$out/$library-simulator.a"
xcodebuild -create-xcframework \
    -library "$out/$library-aarch64-apple-ios.a" -headers "$headers" \
    -library "$out/$library-simulator.a" -headers "$headers" \
    -output "$product"
cp "$swift" "$out/$module.swift"
plutil -lint "$product/Info.plist"
for arch in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios simulator; do
    rm -f -- "$out/$library-$arch.a"
done
python3 -B "$(dirname "$0")/../../../scripts/verified_retention.py" apple "$out" "$(basename "$product")"
