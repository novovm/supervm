#!/usr/bin/env python3
"""Check NOVOVM packages against the technical director UCA without executing package code."""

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
# The verifier and these H0/H26 pins come from the trusted checkout, never
# from an archive or an operator-selected issuer. See nov_network.rs.
CHAIN = 4342385803560443
GENESIS = bytes.fromhex("831e497a8eceec46c0f562d434054e3b0d09e24df85672cf626b6f2f9f88bcfe")
PROTOCOL = bytes.fromhex("3350b78d77d78fc4ebf24f2caf32488113a983f17c3ab2889fd847f13c7970ef")
DIRECTOR = bytes.fromhex("9045484ad67146d3109302b47edaf735e0394500b8aead135b225dc2b818b995")
TARGETS = {
    "windows": ("x86_64-pc-windows-msvc", "novovm_unified_windows_release_v1"),
    "linux": ("x86_64-unknown-linux-gnu", "novovm_unified_linux_release_v3"),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def load_json(document):
    def unique(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), "Duplicate JSON field")
        return obj
    return json.loads(document.decode("utf-8-sig"), object_pairs_hook=unique)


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

    manifest = load_json((root / prefix / "manifest.json").read_bytes())
    require(manifest["platform"] == platform and manifest["profile"] == "fullmax"
            and manifest["source_commit"] == manifest["source"]["commit"] == source["aoem_commit"]
            and manifest["source"]["dirty"] is False
            and manifest["cargo_lock_sha256"] == source["aoem_cargo_lock_sha256"],
            f"Inconsistent {platform} FULLMAX source or lockfile")
    require(manifest["proof_scope"] == "native-uca-v1"
            and manifest["sample_signing_providers_included"] is False,
            f"Incorrect {platform} AOEM proof or signing scope")
    sdk = load_json((root / "aoem/aoem-sdk-manifest.json").read_bytes())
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
    manifest = load_json(document)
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
    binary = "novovm-node.exe" if platform == "windows" else "novovm-node"
    nodes = [name for name in hashes if Path(name).name == binary]
    require(nodes == [f"bin/{binary}"], f"Expected one verified {platform} node in bin")
    report["node_sha256"] = hashes[nodes[0]]
    return locks, report


def octets(value, size=32):
    require(type(value) is list and len(value) == size and any(value)
            and all(type(b) is int and 0 <= b <= 255 for b in value), "Invalid release bytes")
    return bytes(value)


def platform_pins(result):
    return {name: list(bytes.fromhex(result[source])) for name, source in (
        ("manifest_sha256", "release_manifest_sha256"),
        ("node_sha256", "node_sha256"),
        ("aoem_sha256", "aoem_runtime_sha256"),
    )}


def signing_bytes(plan):
    # NetworkUpgrade::signing_bytes, with fixed platform and field order.
    require(set(plan) == {"previous", "next", "rules_sha256", *TARGETS}
            and plan["windows"] != plan["linux"], "Invalid upgrade targets")
    prev, nxt = plan["previous"], plan["next"]
    require(type(prev) is int and type(nxt) is int and 0 < prev < nxt <= 0xffffffff,
            "Invalid version transition")
    body = bytearray(b"NOVOVM/technical-director/upgrade/v1\0")
    body.extend(CHAIN.to_bytes(8, "big") + GENESIS + PROTOCOL + b"3012600\0" + DIRECTOR)
    body.extend(prev.to_bytes(4, "big") + nxt.to_bytes(4, "big") + octets(plan["rules_sha256"]))
    keys = ("manifest_sha256", "node_sha256", "aoem_sha256")
    for platform in ("windows", "linux"):
        require(set(plan[platform]) == set(keys), "Invalid target fields")
        for key in keys:
            body.extend(octets(plan[platform][key]))
    return bytes(body)


def upgrade_review(path, releases):
    require(set(releases) == set(TARGETS), "Review requires both platform packages")
    record = load_json(path.read_bytes())
    review = record["data"]
    require(record["ok"] is True and record["command"] == "native-business-activation"
            and review["action"] == "prepare-private-payment", "Expected a successful native review")
    activation = review["activation"]
    ctx = activation["context"]
    require(type(ctx["chain_id"]) is int and ctx["chain_id"] == CHAIN
            and octets(ctx["genesis_config_commitment"]) == GENESIS
            and octets(ctx["protocol_commitment"]) == PROTOCOL, "Wrong network")
    rules = hashlib.sha256(b"NOVOVM/business-rule-transition/v1\0")
    plan = {"rules_sha256": review["rules_sha256"]}
    for stage in ("previous", "next"):
        rule = activation[stage]
        version = rule["semantic_version"]
        require(type(version) is int and 0 < version <= 0xffffffff, "Invalid rule version")
        rules.update(octets(rule["program"]) + version.to_bytes(4, "big")
                     + octets(rule["effects"]) + octets(rule["receipts"]))
        plan[stage] = version
    require(octets(plan["rules_sha256"]) == rules.digest(), "Changed rule transition")
    plan.update({platform: platform_pins(result) for platform, result in releases.items()})
    return plan


def verify_director(args, releases):
    # Use the existing AOEM ML-DSA-65 verifier on the local trusted host.
    import ctypes as c

    record = load_json(args.director_release.read_bytes())
    require(set(record) == {"upgrade", "public_key", "signature"}, "Expected a DirectorRelease")
    key = octets(record["public_key"], 1952)
    sig = octets(record["signature"], 3309)
    require(hashlib.sha256(b"uca-primary-key-ref-v2mldsa65\0" + key).digest() == DIRECTOR,
            "Wrong director key")
    plan = record["upgrade"]
    message = signing_bytes(plan)
    for platform, result in releases.items():
        require(plan[platform] == platform_pins(result), f"Unsigned or changed {platform} package")
    require(args.trusted_aoem and args.trusted_aoem_sha256, "Missing local verification runtime pin")
    runtime = args.trusted_aoem.resolve(strict=True)
    for platform in releases:
        require(not runtime.is_relative_to(getattr(args, platform).resolve()),
                "Do not execute code from a package being checked")
    require(stat.S_ISREG(plain(runtime).st_mode) and digest(runtime) == args.trusted_aoem_sha256,
            "Untrusted verification runtime")
    lib = c.CDLL(str(runtime))
    verify = lib.aoem_mldsa_verify
    verify.argtypes = [c.c_uint32, c.c_char_p, c.c_size_t, c.c_char_p, c.c_size_t,
                       c.c_char_p, c.c_size_t, c.POINTER(c.c_uint32)]
    verify.restype = c.c_int32
    context = b"NOVOVM/consensus/ML-DSA-65/v2"
    framed = bytes((0, len(context))) + context + message
    valid = c.c_uint32()
    rc = verify(65, key, len(key), framed, len(framed), sig, len(sig), c.byref(valid))
    require(rc == 0 and valid.value == 1, "Director signature verification failed")
    return message


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--prepare-director", type=Path, metavar="NATIVE_REVIEW",
                      help="Inspect both builds for the owner. Never authorizes installation.")
    mode.add_argument("--director-release", type=Path, help="Public signed DirectorRelease JSON")
    parser.add_argument("--trusted-aoem", type=Path, help="Already trusted local AOEM library")
    parser.add_argument("--trusted-aoem-sha256", help="Independent SHA-256 pin of that library")
    parser.add_argument("--novovm-commit", required=True)
    parser.add_argument("--aoem-commit", required=True)
    for platform in TARGETS:
        parser.add_argument(f"--{platform}", type=Path, help="Extracted standard base package")
    args = parser.parse_args()
    try:
        require(all(re.fullmatch(r"[0-9a-f]{40}", item) for item in (args.novovm_commit, args.aoem_commit)),
                "Expected full lowercase commit IDs")
        releases = {}
        lock_pairs = set()
        for platform in TARGETS:
            if getattr(args, platform):
                locks, releases[platform] = verify_package(args, platform)
                lock_pairs.add(locks)
        require(releases, "Provide at least one platform package")
        require(len(lock_pairs) == 1, "Release Cargo locks differ across platforms")
        locks = lock_pairs.pop()
        report = {"novovm_commit": args.novovm_commit, "aoem_commit": args.aoem_commit,
                  "novovm_cargo_lock_sha256": locks[0], "aoem_cargo_lock_sha256": locks[1],
                  "issuer": "3012600", **releases}
        if args.prepare_director:
            plan = upgrade_review(args.prepare_director, releases)
            message = signing_bytes(plan)
            report.update(verified=False, status="unsigned_review", upgrade_review=plan)
        else:
            message = verify_director(args, releases)
            report.update(verified=True, status="director_verified")
        report["upgrade_sha256"] = hashlib.sha256(message).hexdigest()
    except (KeyError, OSError, TypeError, ValueError, AttributeError) as error:
        print(f"Release verification failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2))
    if not report["verified"]:
        return 0
    helper = Path(__file__).with_name("verified_retention.py")
    managed = Path(__file__).resolve().parents[1] / "artifacts" / "product-overlay"
    for platform in releases:
        folder = getattr(args, platform).absolute()
        if helper.is_file() and folder.parent == managed:
            subprocess.run([sys.executable, "-B", str(helper), "signed", str(folder),
                            releases[platform]["release_manifest_sha256"]], check=False)
    return 0


if __name__ == "__main__":
    sys.exit(main())
