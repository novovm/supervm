#!/usr/bin/env python3
"""Verify signed NOVOVM Windows and Linux releases without running them."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys


MANIFEST = "release-manifest.json"
CHECKSUMS = "CHECKSUMS.sha256"
NAMESPACE = "novovm-release"
TARGETS = {
    "windows": ("x86_64-pc-windows-msvc", "novovm_unified_windows_release_v1"),
    "linux": ("x86_64-unknown-linux-gnu", "novovm_unified_linux_release_v3"),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def plain(path):
    info = path.lstat()
    require(not stat.S_ISLNK(info.st_mode) and not getattr(info, "st_file_attributes", 0) & 0x400,
            f"Linked or redirected package path: {path}")
    return info


def package_files(root):
    for path in (root, *root.parents):
        require(stat.S_ISDIR(plain(path).st_mode), f"Expected directory: {path}")
    files = set()
    directories = [root]
    while directories:
        for path in directories.pop().iterdir():
            mode = plain(path).st_mode
            if stat.S_ISDIR(mode):
                directories.append(path)
            else:
                require(stat.S_ISREG(mode), f"Expected regular package file: {path}")
                files.add(path.relative_to(root).as_posix())
    return files


def verify_aoem(root, platform, source, runtime, hashes):
    prefix = f"aoem/{platform}/"
    core = "core/bin/" + ("aoem_ffi.dll" if platform == "windows" else "libaoem_ffi.so")
    platform_id = f"{platform}-x86_64"
    index = prefix + CHECKSUMS
    require(hashes[index] == source["aoem_platform_inventory_sha256"],
            f"Incorrect {platform} nested AOEM inventory digest")
    inventory = {}
    for line in (root / index).read_text(encoding="utf-8").splitlines():
        if not line:
            continue
        match = re.fullmatch(r"([0-9a-fA-F]{64})  ([A-Za-z0-9._-]+(?:/[A-Za-z0-9._-]+)*)", line)
        require(match, f"Malformed {platform} AOEM checksum row")
        sha, name = match.groups()
        require(name not in inventory, f"Duplicate {platform} AOEM checksum row: {name}")
        inventory[name] = sha.lower()
    payload = {path.removeprefix(prefix): sha for path, sha in hashes.items()
               if path.startswith(prefix) and path != index}
    require(inventory == payload, f"{platform} AOEM inventory differs from signed package contents")

    manifest = json.loads((root / prefix / "manifest.json").read_text(encoding="utf-8-sig"))
    require(manifest["platform"] == platform and manifest["profile"] == "fullmax"
            and manifest["source_commit"] == manifest["source"]["commit"] == source["aoem_commit"]
            and manifest["source"]["dirty"] is False
            and manifest["cargo_lock_sha256"] == source["aoem_cargo_lock_sha256"],
            f"Inconsistent {platform} FULLMAX source or lockfile")
    require(manifest["proof_scope"] == "native-uca-v1"
            and manifest["sample_signing_providers_included"] is False,
            f"Incorrect {platform} AOEM proof or signing scope")
    sdk = json.loads((root / "aoem/aoem-sdk-manifest.json").read_text(encoding="utf-8-sig"))
    library = sdk["platforms"][platform_id]
    require(runtime["platform"] == platform_id and runtime["path"] == prefix + core
            and manifest["core_dll"] == core and library["library"] == f"{platform}/{core}"
            and isinstance(library["library_sha256"], str)
            and library["library_sha256"].lower() == runtime["sha256"] == inventory[core],
            f"Inconsistent {platform} AOEM runtime path or digest")


def verify_package(args, platform):
    root = Path(os.path.abspath(getattr(args, platform)))
    files = package_files(root)
    require({MANIFEST, CHECKSUMS} <= files, f"Missing {platform} package metadata")
    document = (root / MANIFEST).read_bytes()
    result = subprocess.run(
        ["ssh-keygen", "-Y", "verify", "-f", str(args.allowed_signers), "-I", args.signer,
         "-n", NAMESPACE, "-s", str(getattr(args, f"{platform}_signature"))],
        input=document, capture_output=True, check=False,
    )
    require(result.returncode == 0, f"Untrusted {platform} release manifest signature")
    manifest = json.loads(document.decode("utf-8-sig"))
    target, scope = TARGETS[platform]
    require(manifest["target"] == target and manifest["scope"] == scope,
            f"Incorrect {platform} base release target or scope")
    source = manifest["release_source"]
    require(manifest["git_commit"] == source["novovm_commit"] == args.novovm_commit
            and source["aoem_commit"] == args.aoem_commit,
            f"Incorrect {platform} NOVOVM or AOEM release commit")
    locks = (source["novovm_cargo_lock_sha256"], source["aoem_cargo_lock_sha256"])
    require(all(re.fullmatch(r"[0-9a-f]{64}", item) for item in locks), "Invalid Cargo lock digest")

    expected = {MANIFEST, CHECKSUMS}
    names = {name.casefold() for name in expected}
    rows = []
    hashes = {}
    for entry in manifest["artifacts"]:
        name = entry["path"]
        require(name in files and name.casefold() not in names,
                f"Missing, duplicate or conflicting {platform} artifact: {name}")
        path = root / name
        sha = entry["sha256"]
        require(path.stat().st_size == entry["bytes"] and digest(path) == sha,
                f"Changed {platform} artifact: {name}")
        expected.add(name)
        names.add(name.casefold())
        rows.append(f"{sha}  {name}\n")
        hashes[name] = sha
    require(files == expected, f"Unexpected {platform} package files: {sorted(files - expected)}")
    require((root / CHECKSUMS).read_bytes() == "".join(rows).encode(),
            f"Changed {platform} checksum index")
    runtime = manifest["aoem_runtime"]
    verify_aoem(root, platform, source, runtime, hashes)
    report = {
        "target": target,
        "release_manifest_sha256": hashlib.sha256(document).hexdigest(),
        "aoem_runtime_sha256": runtime["sha256"],
        "artifacts_verified": len(rows),
    }
    if getattr(args, "activation_review", None):
        binary = "novovm-node.exe" if platform == "windows" else "novovm-node"
        nodes = [sha for path, sha in hashes.items() if Path(path).name == binary]
        require(len(nodes) == 1, f"Expected one verified {platform} node")
        report["node_sha256"] = nodes[0]
    return locks, report


def upgrade_review(review_path, releases):
    """Material for the isolated signer, never a signature or an activation."""
    require(set(releases) == set(TARGETS), "Upgrade requires both verified platforms")
    review = json.loads(review_path.read_text(encoding="utf-8-sig"))
    review = review.get("data", review)
    require(review["action"] == "prepare-private-payment", "Wrong activation review")
    activation = review["activation"]
    previous = activation["previous"]["semantic_version"]
    nxt = activation["next"]["semantic_version"]
    rules = review["rules_sha256"]
    require(type(previous) is int and type(nxt) is int and 0 < previous < nxt <= 0xffffffff
            and isinstance(rules, list) and len(rules) == 32 and any(rules)
            and all(type(b) is int and 0 <= b <= 255 for b in rules), "Invalid upgrade rules")
    plan = {"previous": previous, "next": nxt, "rules_sha256": rules}
    for platform, result in releases.items():
        plan[platform] = {
            "manifest_sha256": list(bytes.fromhex(result["release_manifest_sha256"])),
            "node_sha256": list(bytes.fromhex(result["node_sha256"])),
            "aoem_sha256": list(bytes.fromhex(result["aoem_runtime_sha256"])),
        }
    return plan


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allowed-signers", required=True, type=Path,
                        help="Independently obtained OpenSSH allowed signers file")
    parser.add_argument("--signer", required=True, help="Expected publisher principal")
    parser.add_argument("--novovm-commit", required=True)
    parser.add_argument("--aoem-commit", required=True)
    parser.add_argument("--activation-review", type=Path,
                        help="Include the director's upgrade review using both verified packages")
    for platform in TARGETS:
        parser.add_argument(f"--{platform}", type=Path, help="Extracted standard base package")
        parser.add_argument(f"--{platform}-signature", type=Path)
    args = parser.parse_args()
    try:
        require(all(re.fullmatch(r"[0-9a-f]{40}", item) for item in (args.novovm_commit, args.aoem_commit)),
                "Expected full lowercase commit IDs")
        releases = {}
        lock_pairs = set()
        for platform in TARGETS:
            package, signature = getattr(args, platform), getattr(args, f"{platform}_signature")
            require(bool(package) == bool(signature), f"{platform} directory and signature are required together")
            if package:
                locks, releases[platform] = verify_package(args, platform)
                lock_pairs.add(locks)
        require(releases, "Provide at least one platform package")
        require(len(lock_pairs) == 1, "Release Cargo locks differ across platforms")
        if args.activation_review:
            plan = upgrade_review(args.activation_review, releases)
    except (KeyError, OSError, TypeError, ValueError, AttributeError) as error:
        print(f"Release verification failed: {error}", file=sys.stderr)
        return 1
    # Only register after every requested signature and the cross-platform lock check.
    helper = Path(__file__).with_name("verified_retention.py")
    managed = Path(__file__).resolve().parents[1] / "artifacts" / "product-overlay"
    for platform in releases:
        folder = getattr(args, platform).absolute()
        if helper.is_file() and folder.parent == managed:
            subprocess.run([sys.executable, "-B", str(helper), "signed", str(folder),
                            releases[platform]["release_manifest_sha256"]], check=False)
    if args.activation_review:
        releases["upgrade_review"] = plan
    print(json.dumps({"novovm_commit": args.novovm_commit, "aoem_commit": args.aoem_commit,
                      **releases}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
