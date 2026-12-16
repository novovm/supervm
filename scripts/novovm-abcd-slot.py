"""Prepare one local qualification slot. Only public bytes go to the handoff."""
import argparse
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import subprocess
import sys


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def pinned(path, digest):
    with path.open("rb") as stream:
        check(hashlib.file_digest(stream, "sha256").hexdigest() == digest.lower(),
              f"wrong digest for {path.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=list("ABCD"))
    parser.add_argument("plan", type=Path)
    parser.add_argument("plan_hash")
    parser.add_argument("ip", type=ipaddress.ip_address)
    parser.add_argument("ctl", type=Path)
    parser.add_argument("ctl_hash")
    parser.add_argument("library", type=Path)
    parser.add_argument("library_hash")
    parser.add_argument("--inspect", action="store_true")
    a = parser.parse_args()
    raw = a.plan.read_bytes()
    check(hashlib.sha256(raw).hexdigest() == a.plan_hash.lower(), "plan hash mismatch")
    plan = json.loads(raw)
    slot = plan["hosts"][a.role]
    run, chain = slot["run_id"], slot["chain_id"]
    features = plan["features"]
    if isinstance(features, str):
        features = [v.strip() for v in features.split(",")]
    check(len(run) == 32 and all(c in "0123456789abcdef" for c in run)
          and 7000000000 <= chain < 8000000000 and slot["host"] == a.role
          and slot["platform"] == ("windows" if sys.platform == "win32" else "linux")
          and "consensus-qualification" in features
          and slot["weight"] == 1 and slot["gate_ms"] == 45000
          and type(slot["test_port"]) is int
          and (45000 <= slot["test_port"] < 50000 or (a.role == "B" and slot["test_port"] == 43171)), "wrong qualification target")
    check(not (a.ip.is_unspecified or a.ip.is_loopback or a.ip.is_multicast
               or a.ip.is_link_local), "invalid advertised IP")
    ctl, library = a.ctl.resolve(strict=True), a.library.resolve(strict=True)
    pinned(ctl, a.ctl_hash)
    pinned(library, a.library_hash)
    root = Path(os.environ["LOCALAPPDATA"]) if os.name == "nt" else Path.home()
    base = root / "novovm-qualification" / run / a.role / "custody"
    check(base.resolve() == base, "redirected custody")
    if not a.inspect:
        base.mkdir(mode=0o700, parents=True, exist_ok=False)

    def public(purpose):
        key = base / (purpose + ".key")
        def invoke(action):
            proc = subprocess.run(
                [ctl, "native-identity", action, "--purpose", purpose, "--chain-id",
                 str(chain), "--key-file", key, "--library", library,
                 "--library-sha256", a.library_hash.lower()],
                capture_output=True, check=True)
            data = json.loads(proc.stdout)["data"]
            pub = data["identity"]["public_key"]
            check(data["private_material_exported"] is False and len(bytes(pub)) == 1952,
                  "invalid ML-DSA-65 response")
            return pub
        generated = None if a.inspect else invoke("generate")
        inspected = invoke("inspect")
        check(generated is None or inspected == generated, "custody readback mismatch")
        return inspected

    host = f"[{a.ip}]" if a.ip.version == 6 else str(a.ip)
    doc = dict(role=a.role, run_id=run, chain_id=chain,
               address=f"{host}:{slot['test_port']}",
               validator=public("validator"), transport=public("transport"))
    check(doc["validator"] != doc["transport"], "reused purpose key")
    if a.role == "C":
        key = public("identity")
        check(key not in (doc["validator"], doc["transport"]), "identity key collision")
        ref = hashlib.sha256(b"uca-primary-key-ref-v2mldsa65\0" + bytes(key)).hexdigest()
        identity = dict(uca_id="uca:" + ref, identity_public_key=key)
    pinned(ctl, a.ctl_hash)
    pinned(library, a.library_hash)
    for name, record in [(a.role, doc)] + ([("identity", identity)] if a.role == "C" else []):
        with open(name + ".json", "x", encoding="utf-8") as stream:
            json.dump(record, stream)


if __name__ == "__main__":
    main()
