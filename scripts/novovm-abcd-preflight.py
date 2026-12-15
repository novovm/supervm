"""Cross-platform artifact and topology preflight only. Never starts a validator."""
import argparse
import hashlib
import json
import platform
import sys
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def plan(root, revision):
    manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8-sig"))
    require(manifest["source"] == revision and manifest["profile"] == "release",
            "wrong build source or profile")
    pins = {}
    for item in manifest["files"]:
        platform, name = item["Path"].replace(chr(92), "/").split("/")[-2:]
        require(platform in ("windows", "linux"), "unknown target")
        suffix = ".exe" if platform == "windows" else ""
        require(name in ("novovm-node" + suffix, "novovm-native-client" + suffix),
                "unexpected executable")
        target = platform + "/" + name
        require(target not in pins, "duplicate binary")
        with (root / target).open("rb") as f:
            digest = hashlib.file_digest(f, "sha256").hexdigest()
        require(digest == item["Hash"].lower(), "binary mismatch: " + target)
        pins[target] = digest
    require(len(pins) == 4, "need both platform pairs")
    hosts = {}
    ports = set()
    domain = None
    for role in "ABCD":
        slot = json.loads((root / (role + ".intent.json")).read_text(encoding="utf-8-sig"))
        run, chain = slot["run_id"], slot["chain_id"]
        require(len(run) == 32 and all(c in "0123456789abcdef" for c in run)
                and 7000000000 <= chain < 8000000000, "invalid qualification domain")
        domain = domain or (run, chain)
        require(domain == (run, chain) and slot["host"] == role and slot["weight"] == 1
                and slot["source"] == revision, "mixed domain, role, weight or source")
        prefix = f"novovm-qualification/{run}/{role}/"
        require(slot["relative_store"] == prefix + "db"
                and slot["relative_identity"] == prefix + "custody", "unsafe storage layout")
        port = slot["test_port"]
        require(type(port) is int and 45000 <= port < 50000 and port not in ports,
                "invalid or duplicate test port")
        ports.add(port)
        require(slot["rounds"] == [77, 88, 444] and slot["gate_ms"] == 45000
                and slot["ready"] is False, "scenario or gate changed")
        hosts[role] = dict(slot, platform="linux" if role == "B" else "windows")
    return dict(source=revision, features=manifest["features"], pins=pins,
                hosts=hosts, qualified=False, stage="staged-files-only")


def verify_host(root, role, expected):
    raw = (root / "preflight.json").read_bytes()
    require(hashlib.sha256(raw).hexdigest() == expected.lower(), "plan hash mismatch")
    data = json.loads(raw)
    os_name = data["hosts"][role]["platform"]
    require(platform.system().lower() == os_name and platform.machine().lower()
            in ("amd64", "x86_64"), "wrong host platform")
    verified = {}
    for stem in ("novovm-node", "novovm-native-client"):
        name = stem + (".exe" if os_name == "windows" else "")
        with (root / name).open("rb") as f:
            digest = hashlib.file_digest(f, "sha256").hexdigest()
        require(digest == data["pins"][os_name + "/" + name], "host binary mismatch")
        verified[name] = digest
    return dict(host=role, plan_sha256=expected, binaries=verified, qualified=False)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("pin", help="source SHA for staging, pinned plan SHA256 for --host")
    parser.add_argument("--host", choices=list("ABCD"))
    args = parser.parse_args()
    result = (verify_host(args.root, args.host, args.pin) if args.host
              else plan(args.root, args.pin))
    print(json.dumps(result, indent=2))
