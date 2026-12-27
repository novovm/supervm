"""Build the Android NOV wallet runtime from a pinned AOEM checkout and package it."""
import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile


def check_source(repo, commit):
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, encoding="utf-8").strip()
    changes = subprocess.check_output(["git", "status", "--porcelain"], cwd=repo)
    if head != commit or changes:
        raise ValueError("The AOEM checkout must be clean and match the requested commit")


def parameter_files(repo, directory):
    pins = repo / "crates/optional/zkvm-executor/src/halo2_backend/public_params.sha256"
    tables = []
    for row in pins.read_text(encoding="ascii").splitlines():
        digest, name = row.split()
        table = directory / name
        if hashlib.sha256(table.read_bytes()).hexdigest() != digest:
            raise ValueError(f"Incorrect public parameter table: {name}")
        tables.append((table, digest))
    if not any(table.name == "pasta-ipa-k16.params" for table, _ in tables):
        raise ValueError("Missing Halo2 B2 path8 K16 public parameter pin")
    if not any(table.name == "pasta-ipa-k19.params" for table, _ in tables):
        raise ValueError("The selected AOEM source has no V10 payment parameter pin")
    return tables


def wallet_library_sha256(lib, tables):
    with lib.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as elf:
        if elf[:6] != b"\x7fELF\x02\x01" or elf[16:20] != bytes.fromhex("0300b700"):
            raise ValueError("The wallet library must be a little-endian AArch64 shared object")
        for table, pin in tables:
            data = table.read_bytes()
            if hashlib.sha256(data).hexdigest() != pin or elf.find(data) < 0:
                raise ValueError(f"Missing embedded public parameters: {table.name}")
        return hashlib.sha256(elf).hexdigest()


def build(args):
    if args.output.suffix.lower() != ".zip":
        raise ValueError("Expected an output ZIP path")
    check_source(args.aoem, args.commit)
    tables = parameter_files(args.aoem, args.params)
    suffix = ".cmd" if os.name == "nt" else ""
    ar = "llvm-ar.exe" if os.name == "nt" else "llvm-ar"
    cc = args.ndk_bin / ("aarch64-linux-android24-clang" + suffix)
    cxx = args.ndk_bin / ("aarch64-linux-android24-clang++" + suffix)
    env = dict(os.environ, AOEM_FULLMAX_UCA_PARAMS_DIR=str(args.params),
               CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=str(cc),
               CC_aarch64_linux_android=str(cc), CXX_aarch64_linux_android=str(cxx),
               AR_aarch64_linux_android=str(args.ndk_bin / ar))
    cache = (Path("D:/DevCache/NOVOVM/cargo") if os.name == "nt" and Path("D:/WEB3_AI").is_dir()
             else Path.home() / ".cache" / "novovm") / "crypto-wallet-android-arm64"
    env.update(CARGO_TARGET_DIR=str(cache), CARGO_BUILD_BUILD_DIR=str(cache))
    command = ["cargo", "build", "--target-dir", str(cache), "--locked", "--release", "--target", "aarch64-linux-android",
               "--no-default-features", "--features", "native-uca-vulkan,mldsa,nov-b2-wallet", "--lib",
               "--manifest-path", "crates/ffi/aoem-ffi/Cargo.toml",
               "--message-format=json-render-diagnostics"]
    output = subprocess.check_output(command, cwd=args.aoem, env=env, encoding="utf-8")
    libs = []
    for line in output.splitlines():
        artifact = json.loads(line)
        if artifact.get("reason") != "compiler-artifact" or artifact["target"]["name"] != "aoem_ffi":
            continue
        libs.extend(Path(name) for name in artifact["filenames"] if Path(name).name == "libaoem_ffi.so")
    if len(libs) != 1:
        raise ValueError("Cargo did not produce exactly one AOEM Android library")
    lib = libs[0]
    sha = wallet_library_sha256(lib, tables)
    check_source(args.aoem, args.commit)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        subprocess.run(["pwsh", "-NoProfile", "-File", str(Path(__file__).with_name("build-ndk-sdk.ps1")),
                        "-Library", str(lib), "-ExpectedSha256", sha, "-AoemRoot", str(args.aoem),
                        "-AoemCommit", args.commit, "-OutputDir", tmp], check=True)
        archive, = Path(tmp).glob("*.zip")
        with zipfile.ZipFile(archive) as package:
            manifest = json.loads(package.read("manifest.json").decode("utf-8-sig"))
            with package.open("jni/arm64-v8a/libaoem_ffi.so") as member:
                packed_sha = hashlib.file_digest(member, "sha256").hexdigest()
            if manifest["source_commit"] != args.commit or manifest["library_sha256"] != sha or packed_sha != sha:
                raise ValueError("Packaged Android library or source differs from the verified build")
        archive.replace(args.output)
    helper = Path(__file__).resolve().parents[5] / "scripts" / "verified_retention.py"
    if helper.is_file():
        subprocess.run([sys.executable, "-B", str(helper), "wallet", str(args.output.parent),
                        args.output.name, sha], check=False)
    print(f"{args.output}  libaoem_ffi.so SHA-256 {sha}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--commit", required=True, help="full AOEM commit ID")
    for name in ("aoem", "ndk-bin", "params", "output"):
        parser.add_argument("--" + name, type=lambda value: Path(value).resolve(), required=True)
    build(parser.parse_args())
