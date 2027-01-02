#!/usr/bin/env bash
# Run from any SUPERVM clone. Never switch the operator's worktree or push.
set -euo pipefail
base=6881111c705f9fb59db8d798e7a4b442de62ed85
[[ "$(uname -s)" == Darwin ]] || { echo 'macOS with Xcode required' >&2; exit 1; }
git cat-file -e "$base^{commit}"
git merge-base --is-ancestor "$base" origin/main
cd "$(git rev-parse --show-toplevel)"
receipt=
case "${1:-}" in
    '') ;;
    --save-receipt)
        [[ "$(git branch --show-current)" == main ]] || { echo 'Run --save-receipt on main.' >&2; exit 1; }
        receipt="$PWD/docs/receipts/E-novonet-${base:0:8}.txt"
        [[ ! -L docs && ! -L docs/receipts && ! -e "$receipt" && ! -L "$receipt" ]] ||
            { echo 'Check docs/receipts. Existing receipts are never replaced.' >&2; exit 1; }
        ;;
    *) echo 'Usage: qualify-novonet.sh [--save-receipt]' >&2; exit 1 ;;
esac
xcodebuild -version
rustup run 1.100.1 rustc -V
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    rustup target list --toolchain 1.100.1 --installed | grep -Fxq "$target" ||
        { echo "Missing Rust target $target" >&2; exit 1; }
done
udid="$(xcrun simctl list devices booted -j | python3 -c 'import json,sys
devices = json.load(sys.stdin)["devices"]
print(next((d["udid"] for k, ds in devices.items() if ".iOS-" in k for d in ds if d["state"] == "Booted"), ""))')"
[[ -n "$udid" ]] || { echo 'Start one iPhone simulator in Xcode first.' >&2; exit 1; }
out="$(mktemp -d "$HOME/novonet-${base:0:8}.XXXXXX")"
echo "Output $out"
mkdir "$out/source" "$out/sdk"
git archive "$base" | tar -xf - -C "$out/source"
(
    cd "$out/source"
    bash sdk/mobile/apple/build-xcframework.sh "$out/sdk" novonet
)
cd "$out/sdk"
framework=NOVONETNative.xcframework
cat > main.swift <<'SWIFT'
precondition(NOVONET.networkKind(mask: 1) == .wifi)
precondition(NOVONET.networkKind(mask: 9) == .tunnel)
precondition(NOVONET.networkKind(mask: 4) == .ethernet)
precondition(NOVONET.networkKind(mask: 32) == .unknown)
precondition(NOVONET.retryDelayMs(failures: 0) == 2000)
precondition(NOVONET.pulseFresh(current: true, timeoutMs: 50, ageMs: 49))
precondition(!NOVONET.pulseFresh(current: true, timeoutMs: 50, ageMs: 50))
precondition(!NOVONET.pulseFresh(current: false, timeoutMs: 50, ageMs: 1))
print("NOVONET Swift ABI verified")
SWIFT
for spec in arm64-apple-ios14.0 arm64-apple-ios14.0-simulator x86_64-apple-ios14.0-simulator; do
    case "$spec" in
        *-simulator) platform=iphonesimulator; slice=ios-arm64_x86_64-simulator ;;
        *) platform=iphoneos; slice=ios-arm64 ;;
    esac
    dir="$framework/$slice"
    libs=("$dir"/*.a)
    [[ ${#libs[@]} == 1 && -f "${libs[0]}" ]]
    xcrun lipo "${libs[0]}" -verify_arch "${spec%%-*}"
    xcrun --sdk "$platform" swiftc -sdk "$(xcrun --sdk "$platform" --show-sdk-path)" \
        -target "$spec" -I "$dir/Headers" NOVONET.swift main.swift "${libs[0]}" \
        -framework Security -framework SystemConfiguration -framework CoreFoundation \
        -framework Network -lsqlite3 -lz -o "$spec"
done
arch="$(uname -m)"
case "$arch" in arm64|x86_64) ;; *) exit 1 ;; esac
xcrun simctl spawn "$udid" "$PWD/$arch-apple-ios14.0-simulator" | grep -Fx 'NOVONET Swift ABI verified'
{
    printf 'SUPERVM %s\n' "$base"
    date -u '+%Y-%m-%dT%H:%M:%SZ'
    xcodebuild -version
    rustup run 1.100.1 rustc -V
    echo "Swift simulator ABI verified ($arch). Device linking only. No live network validation."
    shasum -a 256 NOVONET.swift "$framework"/Info.plist "$framework"/*/*.a "$framework"/*/Headers/*
} > "$out/E-novonet-receipt.txt"
cat "$out/E-novonet-receipt.txt"
echo "Receipt $out/E-novonet-receipt.txt"
if [[ -n "$receipt" ]]; then
    mkdir -p "$(dirname "$receipt")"
    # Create only this verification summary. No binaries or device logs in Git.
    python3 - "$out/E-novonet-receipt.txt" "$receipt" <<'PY'
from pathlib import Path
import sys
source, target = map(Path, sys.argv[1:])
with target.open("xb") as out:
    out.write(source.read_bytes())
PY
    echo "Saved $receipt for review. No Git changes staged or pushed."
fi
