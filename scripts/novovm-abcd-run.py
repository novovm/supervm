"""One foreground four-seat qualification participant. No remote control.

Run init exactly once. Run existing for every cold reopen. The latter uses
the original bounded foreground tick and its drain, never PID termination.
The participant checks its own independently reviewed config and root pins.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys

helpers = runpy.run_path(str(Path(__file__).with_name("novovm-abcd-manifest.py")))
require, read = helpers["require"], helpers["read"]


def validate(args, plan, config):
    seat = plan["hosts"][args.role]
    domain = config["genesis"]
    init = config["uca_initialization"]
    run = seat["run_id"]
    platform = "windows" if os.name == "nt" else "linux"
    require(re.fullmatch("[0-9a-f]{32}", run) and seat["host"] == args.role
            and seat["platform"] == platform and seat["gate_ms"] == 45000
            and 7000000000 <= seat["chain_id"] < 8000000000
            and seat["chain_id"] == domain["chain_id"]
            and config["profile"] == "native_execution_tick"
            and config["key_storage"] == "protected_v1"
            and not config.get("business_activation") and not config.get("rpc_addr")
            and not config.get("novonet_config_file"), "wrong local profile")
    require(bytes(domain["protocol_commitment"]) ==
            hashlib.sha256(b"NOVOVM/qualification/ml-dsa-65/nuap-only/v1").digest()
            and not domain["allocations"] and not init["accounts"]
            and init["version"] == 3 and len(domain["validators"]) == 4
            and all(v["weight"] == 1 for v in domain["validators"])
            and bytes(init["expected_initial_root"]).hex() == args.root.lower(),
            "unapproved identity-only initial state")
    owner = Path(os.environ["LOCALAPPDATA"]) if os.name == "nt" else Path.home()
    base = owner / "novovm-qualification" / run / args.role
    for field, name in (("database", "db"), ("signing_key_file", "custody/validator.key"),
                        ("transport_key_file", "custody/transport.key")):
        path = base / name
        require(Path(config[field]) == path and path.resolve() == path, "outside local run")
    require(Path(config["database"]).exists() == (args.action == "existing"),
            "database state conflicts with requested mode")
    return platform


def pin(path, expected):
    with path.open("rb") as stream:
        require(hashlib.file_digest(stream, "sha256").hexdigest() == expected.lower(),
                "artifact mismatch: " + path.name)


def execute(args):
    root = args.package.resolve(strict=True)
    plan = read(root / "preflight.json", args.plan_sha256)
    config = read(args.config, args.config_sha256)
    platform = validate(args, plan, config)
    suffix = ".exe" if os.name == "nt" else ""
    node = root / ("novovm-node" + suffix)
    ctl = root / ("novovmctl" + suffix)
    pin(node, plan["pins"][platform + "/" + node.name])
    pin(ctl, args.ctl_sha256)
    library = Path(config["library"])
    require(library.resolve(strict=True).parent == root, "library outside package")
    pin(library, args.library_sha256)
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith(("NOVOVM_", "AOEM_"))}
    if args.storage_cache_budget_bytes is not None:
        require(args.action == "existing" and args.storage_cache_budget_bytes > 0,
                "cache budget requires an existing database and positive bytes")
        env["NOVOVM_STORAGE_CACHE_BUDGET_BYTES"] = str(args.storage_cache_budget_bytes)
    env["NOVOVM_AOEM_DLL"] = str(library)
    if args.nuap_reference:
        require(args.action == "existing" and config["genesis"]["chain_id"] == 7875411804
                and args.trace_nuap and args.nuap_reference == plan["source"]
                and re.fullmatch("[0-9a-f]{40}", args.nuap_reference),
                "ordered references require the exact reviewed ABCD source and trace")
        env["NOVOVM_ABCD_NUAP_REFERENCE"] = "1"
    config_path = str(args.config.resolve(strict=True))
    if args.action == "init":
        result = subprocess.run([ctl, "native-genesis", "initialize", "--config", config_path,
                                 "--library-sha256", args.library_sha256.lower()],
                                env=env, stdout=subprocess.PIPE, check=True)
        receipt = json.loads(result.stdout)
        data = receipt["data"]
        require(receipt["ok"] and data["initial_state_persisted"]
                and data["initial_state_root"] == args.root.lower()
                and data["original_owners_drained"] and not data["consensus_vote_signed"]
                and not data["network_opened"], "unexpected offline initialization result")
        print(json.dumps(receipt))
        return
    require(args.run_ms and args.run_ms > 0 and args.progress, "need run time and new progress file")
    progress = args.progress.resolve()
    require(progress.parent == root and not os.path.lexists(progress), "unsafe progress path")
    env.update(NOVOVM_NODE_MODE="native_execution_tick",
               NOVOVM_NATIVE_EXECUTION_CONFIG=config_path,
               NOVOVM_NATIVE_EXECUTION_START="existing",
               NOVOVM_NATIVE_EXECUTION_RUN_MS=str(args.run_ms),
               NOVOVM_NATIVE_EXECUTION_PIPELINE_PROGRESS_REPORT_PATH=str(progress))
    if args.trace_delivery:
        env["NOVOVM_PROFILE_NATIVE_DELIVERY"] = "1"
        env["NOVOVM_PROFILE_NATIVE_IO"] = "1"
    if args.profile_stages or args.trace_delivery:
        env["NOVOVM_PROFILE_STAGES"] = "1"
    if args.trace_nuap and "NOVOVM_ABCD_ORDER_HINT" in os.environ:
        hint = Path(os.environ["NOVOVM_ABCD_ORDER_HINT"])
        require(hint.is_absolute() and hint.resolve().parent == root and
                not os.path.lexists(hint), "need fresh local hint directory")
        hint.mkdir()
        env["NOVOVM_ABCD_ORDER_HINT"] = str(hint)
    if args.trace_nuap:
        trace = progress.with_suffix(".nuap.csv")
        require(not os.path.lexists(trace), "trace exists")
        env["NOVOVM_NUAP_TRACE"] = str(trace)
        env["NOVOVM_PROFILE_CRITICAL_PATH"] = "1"
        env["NOVOVM_PROFILE_CONTROL_WORK"] = "0"
        env["NOVOVM_PROFILE_STAGES"] = "1"
    if args.progress_interval_ms is not None:
        require(args.progress_interval_ms > 0, "invalid progress interval")
        env["NOVOVM_NATIVE_EXECUTION_PIPELINE_PROGRESS_REPORT_INTERVAL_MS"] = str(args.progress_interval_ms)
    subprocess.run([node], env=env, check=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("action", choices=["init", "existing"])
    p.add_argument("role", choices=list("ABCD"))
    p.add_argument("package", type=Path)
    p.add_argument("config", type=Path)
    for field in ["plan", "config", "ctl", "library"]:
        p.add_argument("--" + field + "-sha256", required=True)
    p.add_argument("--root", required=True, help="independently reviewed initial state root")
    p.add_argument("--storage-cache-budget-bytes", type=int, help="local AOEM block cache allowance")
    p.add_argument("--run-ms", type=int)
    p.add_argument("--progress", type=Path)
    p.add_argument("--trace-nuap", action="store_true")
    p.add_argument("--nuap-reference", metavar="SOURCE_SHA",
                   help="enable only on four compatible ABCD qualification peers")
    p.add_argument("--trace-delivery", action="store_true",
                   help="capture bounded transport events separately from throughput runs")
    p.add_argument("--profile-stages", action="store_true",
                   help="enable existing bounded stage profiling for this run only")
    p.add_argument("--progress-interval-ms", type=int, help="progress sampling only, not a consensus timer")
    execute(p.parse_args())
