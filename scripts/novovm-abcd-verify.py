"""Bind one NUAP client observation to four snapshots and a fresh archive check.

Use a drained detached copy and independently pinned config, library, request
and witness executable. No submission, private key access or TPS inference.
The four progress files are operational observations, not individual votes.
"""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import time

helpers = runpy.run_path(str(Path(__file__).with_name("novovm-abcd-metrics.py")))
require, unique, array, integer, digest, domain = (
    helpers[k] for k in ("require", "unique", "array", "integer", "digest", "domain")
)


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"), object_pairs_hook=unique)


def pin(path, expected):
    with path.open("rb") as stream:
        require(hashlib.file_digest(stream, "sha256").hexdigest() == digest(expected),
                "pin mismatch " + path.name)


def verify(args):
    start = time.monotonic_ns()
    for path, expected in [(args.witness, args.witness_sha256),
                           (args.config, args.config_sha256),
                           (args.request, args.request_sha256)]:
        pin(path, expected)
    g = read(args.config)["genesis"]
    plan = dict(chain_id=g["chain_id"], genesis=g["genesis_config_commitment"],
                protocol=g["protocol_commitment"])
    submitted = domain(plan, read(args.submit))
    require(submitted["kind"] == "transport_delivery_only" and submitted["finalized"] is False
            and integer(submitted["rows"]) == 1, "not single delivery")
    observation = domain(plan, read(args.query))
    require(observation["kind"] == "node_observation" and
            observation["independently_verified_finality"] is False, "wrong query type")
    result = observation["answer"]["UcaApplicationCommand"]["Finalized"]
    height = integer(result["height"], 1)
    head = None
    require(len({p.resolve() for p in args.snapshots}) == 4, "duplicate snapshot path")
    for path in args.snapshots:
        s = read(path)
        require(s["chain_id"] == plan["chain_id"] and integer(s["execution_failures"]) == 0
                and integer(s["durable_decisions"], 1), "seat failed")
        sessions = s.get("session_established")
        if sessions is None:
            peers = [p for p in s["consensus_diagnostic"]["configured_peers"] if p.get("validator")]
            require(len({p["validator"] for p in peers}) == 3, "missing validator peer")
            sessions = [p["session_established"] for p in peers]
        require(len(sessions) == 3 and all(v is True for v in sessions), "peer disconnected")
        require(head is None or head == s["head"], "divergent head")
        head = s["head"]
    require(head["height"] >= height, "stale head")
    run = subprocess.run([args.witness.resolve(), args.config, args.config_sha256,
                          args.copy, args.library_sha256, json.dumps(head, separators=(",", ":")),
                          str(height), args.request_sha256], capture_output=True, check=False)
    if run.returncode:
        raise ValueError("archive verifier rejected input: " +
                         run.stderr.decode("utf-8", "replace")[:512])
    proof = json.loads(run.stdout, object_pairs_hook=unique)
    require(proof["kind"] == "certified_nuap_archive"
            and all(proof[key] == value for key, value in plan.items())
            and array(proof["request_sha256"]) == args.request_sha256
            and proof["height"] == proof["point"]["height"] == height
            and all(array(proof["point"][k]) == array(result[k])
                    for k in ("block_hash", "state_root"))
            and json.dumps(proof["receipt"], sort_keys=True) ==
            json.dumps(result["receipt"], sort_keys=True), "client/verified archive mismatch")
    return dict(height=height, block_hash=array(result["block_hash"]),
                state_root=array(result["state_root"]), command_id=array(proof["command_id"]),
                round=proof["round"], index=proof["index"], request_sha256=args.request_sha256,
                matching_heads=4, independently_verified_finality=True,
                offline_check_ns=time.monotonic_ns() - start)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ["witness", "config", "copy", "request", "submit", "query"]:
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ["witness", "config", "library", "request"]:
        parser.add_argument("--" + name + "-sha256", type=str.lower, required=True)
    parser.add_argument("snapshots", type=Path, nargs=4, metavar="SEAT")
    print(json.dumps(verify(parser.parse_args())))
