#!/usr/bin/env bash
set -euo pipefail

source_root="$(cd "${1:?supply the AOEM source checkout}" && pwd)"
source_commit="${2:?supply the approved AOEM commit}"
params="$(cd "${3:?supply the approved public IPA parameter directory}" && pwd)"
output="${4:?supply an output directory}"
mkdir -p "$output"
output="$(cd "$output" && pwd)"
product="$output/AOEMCryptoNative.xcframework"

if [[ -e "$product" ]]; then
    printf 'Choose an output directory without an AOEM Crypto XCFramework.\n' >&2
    exit 1
fi
test "$(git -C "$source_root" rev-parse HEAD)" = "$source_commit"
git -C "$source_root" diff --quiet "$source_commit" -- Cargo.toml Cargo.lock crates
xcodebuild -version
test -x "${AOEM_GLSLC_PATH:?set AOEM_GLSLC_PATH to the approved host shader compiler}"
export AOEM_GPU_SHADER_COMPILE=1
export AOEM_FULLMAX_UCA_PARAMS_DIR="$params"
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-14.0}"
export CARGO_TARGET_DIR="$HOME/Library/Caches/novovm/crypto-apple"
export CARGO_BUILD_BUILD_DIR="$CARGO_TARGET_DIR"

for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    case "$target" in
        aarch64-apple-ios) platform=iphoneos ;;
        *) platform=iphonesimulator ;;
    esac
    SDKROOT="$(xcrun --sdk "$platform" --show-sdk-path)" \
        cargo +1.100.1 rustc --manifest-path "$source_root/Cargo.toml" --locked --release \
            --no-default-features --features mldsa,native-uca,privacy-verify -p aoem-ffi --lib \
            --target "$target" --crate-type staticlib
    archive="$CARGO_TARGET_DIR/$target/release/libaoem_ffi.a"
    if xcrun --find bitcode_strip >/dev/null 2>&1; then
        xcrun bitcode_strip "$archive" -r -o "$output/libaoem_ffi-$target.a"
    elif command -v llvm-objcopy >/dev/null 2>&1; then
        llvm-objcopy --remove-section=__LLVM,__bitcode --remove-section=__LLVM,__cmdline \
            "$archive" "$output/libaoem_ffi-$target.a"
    else
        cp "$archive" "$output/libaoem_ffi-$target.a"
    fi
done

headers="$output/include"
mkdir -p "$headers"
cp "$source_root/crates/ffi/aoem-ffi/include/aoem.h" "$headers/aoem.h"
cat > "$headers/module.modulemap" <<'MODULEMAP'
module AOEMCryptoNative {
    header "aoem.h"
    export *
}
MODULEMAP
xcrun lipo -create "$output/libaoem_ffi-aarch64-apple-ios-sim.a" \
    "$output/libaoem_ffi-x86_64-apple-ios.a" -output "$output/libaoem_ffi-simulator.a"
xcodebuild -create-xcframework \
    -library "$output/libaoem_ffi-aarch64-apple-ios.a" -headers "$headers" \
    -library "$output/libaoem_ffi-simulator.a" -headers "$headers" -output "$product"
printf '%s\n' "$source_commit" > "$output/AOEM_SOURCE_COMMIT"
(cd "$output" && find AOEMCryptoNative.xcframework -type f -exec shasum -a 256 {} + | LC_ALL=C sort) \
    > "$output/SHA256SUMS"
plutil -lint "$product/Info.plist"
(cd "$output" && shasum -a 256 -c SHA256SUMS)
for arch in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios simulator; do
    rm -f -- "$output/libaoem_ffi-$arch.a"
done
python3 -B "$(dirname "$0")/../../../../../scripts/verified_retention.py" apple "$output" "$(basename "$product")"
