"""Render local resident config from the separately pinned novovmctl Verify result.
No database access, signing or service start. The node re-verifies the approvals.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy

manifest = runpy.run_path(str(Path(__file__).with_name("novovm-abcd-manifest.py")))
read, require = manifest["read"], manifest["require"]


def render(args):
    plan = read(args.preflight, args.plan_sha256)
    report = read(args.fragment, args.fragment_sha256)["data"]
    require(report["identity_only_qualification_verified"] is True
            and report["expected_domain_verified"] is True, "missing signed identity verification")
    fragment = report["review_only_startup_fragment"]
    genesis = fragment["genesis"].copy()
    init = fragment["uca_initialization"]
    slots = [read(p) for p in args.slots]
    require(init["version"] == 3 and not init["accounts"] and not init.get("pages")
            and len(init["identities"]) == len(init["approvals"]) == 1,
            "expected inline v3 identity only")
    expected = manifest["build"](plan, slots, init["identities"][0], genesis["policy"],
                                 genesis["timestamp_unix_ms"], {})
    domain = init["expected_signing_domain"]
    require(len(bytes(domain)) == 32 and any(domain), "invalid signing domain")
    expected["genesis"]["genesis_config_commitment"] = domain
    require(genesis == expected["genesis"], "slot or genesis mismatch")
    host = plan["hosts"][args.role]
    root = Path(os.environ["LOCALAPPDATA"]) if os.name == "nt" else Path.home()
    custody = root / host["relative_identity"]
    db = root / host["relative_store"]
    require(custody.resolve() == custody and db.resolve() == db, "redirected paths")
    library = args.library.resolve(strict=True)
    with library.open("rb") as f:
        require(hashlib.file_digest(f, "sha256").hexdigest() == args.library_sha256.lower(),
                "local runtime mismatch")
    require(1 <= args.client_limit <= 61 and 1 <= args.batch_size <= 1024, "invalid limits")
    keys = [custody / (p + ".key") for p in ("validator", "transport")]
    require(all(p.is_file() and p.resolve() == p for p in keys), "missing local custody")
    peers = [dict(public_key=s["validator"], address=s["address"])
             for s in slots if s["role"] != args.role]
    return dict(profile="native_execution_tick", library=str(library), database=str(db),
                signing_key_file=str(keys[0]), transport_key_file=str(keys[1]),
                key_storage="protected_v1", udp_addr=f"{args.bind}:{host['test_port']}",
                peers=peers, learn_authenticated_peer_routes=True,
                native_client_limit=args.client_limit, workers=min(256, os.cpu_count() or 1),
                batch_size=args.batch_size, genesis=genesis, uca_initialization=init)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("role", choices=list("ABCD"))
    for field in ["preflight", "fragment", "library", "output"]:
        p.add_argument("--" + field, required=True, type=Path)
    for field in ["plan", "fragment", "library"]:
        p.add_argument("--" + field + "-sha256", required=True)
    p.add_argument("--slots", type=Path, nargs=4, required=True)
    p.add_argument("--bind", choices=["0.0.0.0", "[::]"], required=True)
    p.add_argument("--client-limit", type=int, required=True)
    p.add_argument("--batch-size", type=int, required=True)
    args = p.parse_args()
    result = render(args)
    with args.output.open("x", encoding="utf-8") as f:
        json.dump(result, f)
