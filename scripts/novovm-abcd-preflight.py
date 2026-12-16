"""Cross-platform artifact and topology preflight only. Never starts a validator."""
import argparse
import hashlib
import json
import platform
import re
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def runtime_pins(root, revision, expected, host_os=None):
    """runtime.json: source, profile, files[{platform, component, name, sha256}].

    Stage files in windows/ and linux/. Copy the unchanged manifest and just
    the local platform files beside preflight.json on each host. Obtain the
    manifest digest independently of the package, never from runtime.json.
    """
    require(re.fullmatch("[0-9a-fA-F]{64}", expected), "invalid runtime manifest pin")
    raw = (root / "runtime.json").read_bytes()
    require(hashlib.sha256(raw).hexdigest() == expected.lower(), "runtime manifest mismatch")
    data = json.loads(raw)
    require(data["source"] == revision and data["profile"] == "release",
            "runtime source or profile mismatch")
    names = {"windows": "aoem_ffi.dll", "linux": "libaoem_ffi.so"}
    slots = {(os, c) for os in names for c in ("aoem", "verifier")}
    pins = {}
    for item in data["files"]:
        os, component, name = item["platform"], item["component"], item["name"]
        require((os, component) in slots, "duplicate or unknown runtime component")
        slots.remove((os, component))
        if component == "aoem":
            require(name == names[os], "wrong AOEM library")
        else:
            require(re.fullmatch(r"[A-Za-z0-9_-]+(?:[.][A-Za-z0-9_-]+)*", name)
                    and name.lower() not in {names[os], "novovm-node", "novovm-native-client",
                                             "novovm-node.exe", "novovm-native-client.exe",
                                             "runtime.json", "preflight.json"},
                    "unsafe or overlapping verifier name")
        digest = item["sha256"].lower()
        require(re.fullmatch("[0-9a-f]{64}", digest), "invalid component hash")
        if host_os is not None and os != host_os:
            continue
        base = root / os if host_os is None else root
        path = base / name
        require(path.is_file() and path.resolve().parent == base.resolve()
                and base.resolve().is_relative_to(root.resolve()) and path.stat().st_size,
                "missing or unsafe runtime file")
        with path.open("rb") as f:
            require(hashlib.file_digest(f, "sha256").hexdigest() == digest,
                    "runtime file mismatch: " + name)
        pins[os + "/" + name] = digest
    require(not slots, "missing runtime component")
    return pins


def plan(root, revision, runtime_sha256=None):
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
        require(type(port) is int
                and (45000 <= port < 50000 or (role == "B" and port == 43171)) and port not in ports,
                "invalid or duplicate test port")
        ports.add(port)
        require(slot["rounds"] == [77, 88, 444] and slot["gate_ms"] == 45000
                and slot["ready"] is False, "scenario or gate changed")
        hosts[role] = dict(slot, platform="linux" if role == "B" else "windows")
    runtime = {} if runtime_sha256 is None else runtime_pins(root, revision, runtime_sha256)
    return dict(runtime_pins=runtime, runtime_sha256=runtime_sha256, ready=False,
                source=revision, features=manifest["features"], pins=pins,
                hosts=hosts, qualified=False, stage="staged-files-only")


def verify_host(root, role, expected, runtime_sha256=None):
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
    runtime = {}
    if data.get("runtime_sha256") is not None:
        require(runtime_sha256 and runtime_sha256.lower() == data["runtime_sha256"].lower(),
                "supply the same independent runtime pin used at staging")
    if runtime_sha256 is not None:
        runtime = runtime_pins(root, data["source"], runtime_sha256, os_name)
        if data.get("runtime_sha256") is not None:
            require(all(data["runtime_pins"][k] == v for k, v in runtime.items()),
                    "staged component mismatch")
    return dict(host=role, plan_sha256=expected, binaries=verified, runtime_pins=runtime,
                runtime_sha256=runtime_sha256, ready=False, qualified=False,
                stage="host-files-only" if runtime else "host-binaries-only")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("pin", help="source SHA for staging, pinned plan SHA256 for --host")
    parser.add_argument("--host", choices=list("ABCD"))
    parser.add_argument("--runtime-sha256", help="independently trusted SHA256 of runtime.json")
    args = parser.parse_args()
    result = (verify_host(args.root, args.host, args.pin, args.runtime_sha256) if args.host
              else plan(args.root, args.pin, args.runtime_sha256))
    print(json.dumps(result, indent=2))
