"""Build an unsigned qualification-only UcaGenesisManifestV2 for v3 approval.

Provide four independently authenticated public slot files (run_id, chain_id,
role, address, validator, transport), one public identity (uca_id and
identity_public_key), and a DirectNovFeePolicy. Keys are JSON byte arrays.
The plan pin authenticates the staging intent only, not the supplied public
keys or IPs. Check each slot against its owner independently. Routes are
local configuration and never enter the Rust genesis commitment. The Rust
approval CLI must validate policy and key ownership before initialization.
"""
import argparse
import hashlib
import ipaddress
import json
from pathlib import Path
import re


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON field")
    return obj


def read(path, pin=None):
    raw = path.read_bytes()
    if pin is not None:
        require(hashlib.sha256(raw).hexdigest() == pin.lower(), "preflight SHA256 mismatch")
    obj = json.loads(raw.decode("utf-8-sig"), object_pairs_hook=unique)
    require(isinstance(obj, dict), "expected JSON object")
    return obj


def public(values, seen):
    require(isinstance(values, list) and len(values) == 1952
            and all(type(v) is int and 0 <= v <= 255 for v in values)
            and any(values), "invalid ML-DSA-65 public key")
    key = bytes(values)
    require(key not in seen, "public key reused across roles or purposes")
    seen.add(key)
    return key


def uint(value, bits):
    return type(value) is int and 0 <= value < 1 << bits


def check_policy(policy):
    # Validate the wire shape. Keep fee semantics in DirectNovFeePolicy::validate.
    strings = set("policy_source resolution_source clearing_constrained_strategy "
                  "mapped_asset_reorg_response_policy".split())
    flags = set("settlement_paused redeem_paused clearing_enabled clearing_require_healthy_risk_buffer "
                "mapped_asset_auto_heal_rollback_enabled".split())
    amounts = set("quote_ttl_ms min_reserve_bucket_nov min_fee_bucket_nov min_risk_buffer_nov "
                  "clearing_daily_nov_hard_limit".split())
    numbers = set("policy_version clearing_constrained_max_slippage_bps "
                  "clearing_constrained_daily_usage_bps".split())
    shares = {"reserve_share_bps", "fee_share_bps", "risk_buffer_share_bps"}
    fields = strings | flags | amounts | numbers
    require(fields <= policy.keys() <= fields | shares | {"amount_fee_v3"}
            and all(type(policy[k]) is str and len(policy[k].encode()) <= 128 for k in strings)
            and all(type(policy[k]) is bool for k in flags)
            and all(uint(policy[k], 128) for k in amounts)
            and all(uint(policy[k], 32) for k in numbers | (shares & policy.keys()))
            and policy["policy_version"] > 0, "invalid fee policy fields")
    amount = policy.get("amount_fee_v3")
    if amount is None:
        require(shares <= policy.keys() and min(policy[k] for k in shares) > 0
                and sum(policy[k] for k in shares) == 10000, "invalid fee shares")
    else:
        small = {"rate_bps", "service_share_bps", "network_share_bps"}
        large = {"minimum_fee_units", "maximum_fee_units"}
        require(isinstance(amount, dict) and set(amount) == small | large | {"rounding", "split_remainder"}
                and all(uint(amount[k], 32) for k in small) and all(uint(amount[k], 128) for k in large)
                and amount["rounding"] in ("floor", "ceil") and amount["split_remainder"] in ("service", "network")
                and policy["policy_version"] >= 3 and not any(policy.get(k) for k in shares),
                "invalid proportional fee fields")


def build(plan, slots, identity, policy, timestamp, ctl_pins):
    require(uint(timestamp, 64) and timestamp > 0, "invalid timestamp_unix_ms")
    check_policy(policy)
    features = plan["features"]
    if isinstance(features, str):
        features = re.split(r"[,\s]+", features)
    require(isinstance(features, list) and "consensus-qualification" in features
            and plan["stage"] == "staged-files-only" and plan["ready"] is False
            and plan["qualified"] is False and set(plan["hosts"]) == set("ABCD"),
            "expected four qualification intents")
    hosts = plan["hosts"]
    chain, run = hosts["A"]["chain_id"], hosts["A"]["run_id"]
    require(uint(chain, 64) and 7000000000 <= chain < 8000000000
            and re.fullmatch("[0-9a-f]{32}", run), "invalid qualification domain")
    require(set(identity) == {"uca_id", "identity_public_key"}, "unexpected identity fields")
    seen = set()
    key = public(identity["identity_public_key"], seen)
    reference = hashlib.sha256(b"uca-primary-key-ref-v2mldsa65\0" + key).hexdigest()
    require(identity["uca_id"] == "uca:" + reference, "identity binding mismatch")
    validators, addresses, ports = {}, set(), set()
    fields = {"run_id", "chain_id", "role", "validator", "transport", "address"}
    for slot in slots:
        require(fields <= slot.keys() <= fields | {"aoem_sha256", "ctl_sha256", "weight"},
                "unexpected public slot fields")
        role = slot["role"]
        require(role in hosts and role not in validators, "unexpected or duplicate role")
        host = hosts[role]
        os_name = "linux" if role == "B" else "windows"
        require(host["platform"] == os_name and host["host"] == role and host["source"] == plan["source"]
                and host["run_id"] == slot["run_id"] == run
                and uint(slot["chain_id"], 64) and uint(host["chain_id"], 64)
                and host["chain_id"] == slot["chain_id"] == chain
                and uint(host["weight"], 64) and uint(slot.get("weight", 1), 64)
                and host["weight"] == slot.get("weight", 1) == 1
                and host["rounds"] == [77, 88, 444] and host["gate_ms"] == 45000
                and host["ready"] is False, "slot and intent disagree")
        if "aoem_sha256" in slot:
            lib = "windows/aoem_ffi.dll" if os_name == "windows" else "linux/libaoem_ffi.so"
            require(slot["aoem_sha256"].lower() == plan["runtime_pins"][lib], "AOEM pin mismatch")
        if "ctl_sha256" in slot:
            require(re.fullmatch("[0-9a-fA-F]{64}", slot["ctl_sha256"])
                    and slot["ctl_sha256"].lower() == ctl_pins.get(os_name), "missing or wrong ctl pin")
        addr, _, port = slot["address"].rpartition(":")
        ip = ipaddress.ip_address(addr.removeprefix("[").removesuffix("]"))
        canonical = f"[{ip}]" if ip.version == 6 else str(ip)
        require(addr == canonical and "%" not in addr and not ip.is_multicast and not ip.is_loopback
                and not ip.is_unspecified and not ip.is_link_local and not ip.is_reserved
                and ip not in addresses and port == str(host["test_port"])
                and uint(host["test_port"], 16)
                and (45000 <= host["test_port"] < 50000 or (role == "B" and host["test_port"] == 43171))
                and port not in ports, "invalid or conflicting route")
        addresses.add(ip)
        ports.add(port)
        public(slot["validator"], seen)
        public(slot["transport"], seen)
        validators[role] = dict(public_key=slot["validator"], transport_public_key=slot["transport"], weight=1)
    require(set(validators) == set("ABCD"), "missing validator")
    protocol = hashlib.sha256(b"NOVOVM/qualification/ml-dsa-65/nuap-only/v1").digest()
    genesis = dict(chain_id=chain, validator_epoch=1, protocol_commitment=list(protocol),
                   genesis_config_commitment=[0] * 32, timestamp_unix_ms=timestamp,
                   validators=[validators[r] for r in "ABCD"], allocations=[], policy=policy)
    return dict(genesis=genesis, identities=[identity], accounts=[])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("preflight", type=Path)
    parser.add_argument("sha256", help="independently trusted preflight SHA256")
    parser.add_argument("--slots", type=Path, nargs=4, required=True)
    parser.add_argument("--identity", type=Path, required=True)
    parser.add_argument("--policy", type=Path, required=True)
    parser.add_argument("--timestamp-ms", type=int, required=True)
    parser.add_argument("--output", type=Path, required=True)
    for platform in ("windows", "linux"):
        parser.add_argument(f"--{platform}-ctl-sha256", type=str.lower)
    args = parser.parse_args(argv)
    try:
        data = build(read(args.preflight, args.sha256), [read(p) for p in args.slots],
                     read(args.identity), read(args.policy), args.timestamp_ms,
                     dict(windows=args.windows_ctl_sha256, linux=args.linux_ctl_sha256))
        raw = (json.dumps(data, separators=(",", ":"), allow_nan=False) + "\n").encode()
        with args.output.open("xb") as f:
            f.write(raw)
        print(hashlib.sha256(raw).hexdigest())
    except (ValueError, TypeError, KeyError, AttributeError, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
