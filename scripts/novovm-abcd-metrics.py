"""Measure captured ABCD client runs, never submit, sign, or verify cryptography.

Usage: python -B scripts/novovm-abcd-metrics.py plan.json PIN rows.jsonl
PIN = independently supplied SHA-256 of the pre-run plan. Plan fields:
run_id, source (full git SHA), chain_id, genesis, protocol (client byte arrays),
profile_sha256, clock_id, requests (signed file SHA-256 -> NUAP or NUIR).
One JSONL row per planned request, from ONE collector's monotonic_ns clock:
run_id, source, clock_id, request_sha256, submitted_ns (before first invocation),
receipt_ns (after Finalized), verified_ns (after independent process exits),
profile_sha256, submit, receipt, verification. Last three are unmodified JSON
outputs of novovm-native-client submit-registration, registration-status and
verify-installed-registration. Bind profile_sha256 to the verifier argument.
Only record successful invocations. For NUAP use submit-application and
application-status with command_id (hex) from the signed intent in the row.
This format accepts NUAP only to receipt with explicit --observations-only.
That mode never reports verified TPS.
Never classify an asset proof as NUAP/private NOV. Unavailable codecs fail closed.
Optional collector timestamps: delivery_ns (submit process returned),
verification_started_ns (immediately before launching the independent verifier).
Stage windows include gaps from first start through last completion. A missing
boundary on any row leaves that business's stage null. The legacy by_business
independent_verification window starts at submission, not verifier launch.
Percentiles use nearest rank and measure client delays only.
Timing is client-observed, including collector delay. Adjacent first observations
are NOT consensus timestamps. This cannot establish host independence, signer
validity, single submission, or physical network conditions.
"""
import argparse
import hashlib
import json
import re
from pathlib import Path


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def integer(value, low=0):
    require(type(value) is int and low <= value < 2**64, "invalid integer")
    return value


def digest(value, size=64):
    require(isinstance(value, str) and re.fullmatch(r"[0-9a-f]{%d}" % size, value)
            and int(value, 16), "invalid digest or ID")
    return value


def array(value):
    require(type(value) is list and len(value) == 32
            and all(type(x) is int and 0 <= x <= 255 for x in value), "invalid hash array")
    return digest(bytes(value).hex())


def domain(plan, report):
    require(integer(report["chain_id"]) == plan["chain_id"]
            and array(report["genesis"]) == array(plan["genesis"])
            and array(report["protocol"]) == array(plan["protocol"])
            and report["scope"] == "native_sdk_operator_v1", "client domain mismatch")
    return report["result"]


def extract(plan, row, seen, observations):
    for field in ("source", "clock_id", "run_id"):
        require(row[field] == plan[field], "mixed run, clock or source")
    require(row["profile_sha256"] == plan["profile_sha256"], "wrong profile")
    request = digest(row["request_sha256"])
    business = plan["requests"][request]
    submit = domain(plan, row["submit"])
    require(submit["kind"] == "transport_delivery_only" and submit["finalized"] is False
            and submit["retain_signed_input"] is True and integer(submit["rows"]) == 1,
            "expected single client delivery")
    receipt = domain(plan, row["receipt"])
    require(receipt["kind"] == "node_observation"
            and receipt["independently_verified_finality"] is False, "invalid observation")
    key = {"NUAP": "UcaApplicationCommand", "NUIR": "UcaRegistration"}[business]
    answer = receipt["answer"]
    require(list(answer) == [key] and list(answer[key]) == ["Finalized"], "not finalized")
    point = answer[key]["Finalized"]
    height, block = integer(point["height"], 1), array(point["block_hash"])
    start, end = integer(row["submitted_ns"]), integer(row["receipt_ns"])
    require(start < end, "invalid receipt timing")
    ids = [("request", request), ("object", array(submit["object_id"]))]
    if business == "NUAP":
        grant = point["receipt"]
        require(array(grant["command_id"]) == digest(row["command_id"])
                and integer(grant["revision"]) == integer(grant["previous_revision"]) + 1
                and type(grant["revoked"]) is bool, "invalid application receipt")
        ids.append(("command", row["command_id"]))
        array(grant["grant_id"])
        array(grant["issuer_key_ref"])
        integer(grant["not_before_height"])
        integer(grant["expires_at_height"])
        root = array(point["state_root"])
        require(observations, "NUAP rows in this format require --observations-only")
    else:
        root = None
    delivery = row.get("delivery_ns")
    if delivery is not None:
        require(start < integer(delivery) <= end, "invalid delivery timing")
    verified = verify_start = None
    if not observations:
        proof = row["verification"]
        require(proof["kind"] in ("certified_registration_state",
                                      "certified_singleton_registration_receipt")
                and proof["independently_verified_finality"] is True
                and proof["success"] is True and proof["request_sha256"] == request
                and integer(proof["chain_id"]) == plan["chain_id"]
                and array(proof["genesis"]) == array(plan["genesis"])
                and integer(proof["height"]) == height and proof["block_hash"] == "0x" + block
                and integer(proof["semantic_version"], 1), "verification mismatch")
        require(isinstance(proof["state_root"], str) and proof["state_root"].startswith("0x"),
                "invalid state root")
        root = digest(proof["state_root"][2:])
        verified = integer(row["verified_ns"])
        require(end < verified, "invalid verification timing")
        verify_start = row.get("verification_started_ns")
        if verify_start is not None:
            require(end <= integer(verify_start) < verified, "invalid verifier start")
    for identity in ids:
        require(identity not in seen, "duplicate " + identity[0])
        seen.add(identity)
    return business, height, block, root, dict(submitted=start, receipt=end, verified=verified,
                                              delivery=delivery, verify_start=verify_start)


def window(times, begin, finish):
    if any(t[begin] is None or t[finish] is None for t in times):
        return None
    elapsed = max(t[finish] for t in times) - min(t[begin] for t in times)
    delays = sorted(t[finish] - t[begin] for t in times)
    percentiles = {f"p{p}_ns": delays[(p * len(times) - 1) // 100] for p in (50, 95, 99)}
    return dict(span_ns=elapsed, tps=len(times) * 1e9 / elapsed, max_ns=delays[-1], **percentiles)


def summarize(times, observations):
    result = dict(count=len(times), receipt=window(times, "submitted", "receipt"))
    if not observations:
        verified = window(times, "submitted", "verified")
        result["independent_verification"] = verified
        result["all_individually_under_45s"] = verified["max_ns"] < 45_000_000_000
    return result


def stages(times, summary):
    # A client receipt provides neither a validator clock nor evidence of four synced hosts.
    verified = summary.get("independent_verification")
    return dict(submit_to_delivery=window(times, "submitted", "delivery"), signature_and_proof=None,
                aoem_execution=None, full_candidate=None, sustained_consensus_finality=None,
                verifier_process=window(times, "verify_start", "verified"), submit_to_verified=verified,
                four_node_sync=None, consensus_finality_latency_ns=None,
                verified_window_under_45s=verified["span_ns"] < 45_000_000_000 if verified else None,
                four_host_gate=None)


def measure(raw, pin, rows, observations=False):
    require(hashlib.sha256(raw).hexdigest() == pin, "plan SHA-256 mismatch")
    plan = json.loads(raw, object_pairs_hook=unique)
    digest(plan["source"], 40)
    digest(plan["run_id"], 32)
    digest(plan["profile_sha256"])
    require(isinstance(plan["clock_id"], str) and plan["clock_id"].strip()
            and 7000000000 <= integer(plan["chain_id"]) < 8000000000
            and type(plan["requests"]) is dict and plan["requests"], "invalid plan")
    seen, blocks, heights, groups = set(), {}, {}, {}
    for index, line in enumerate(rows, 1):
        try:
            business, height, block, root, times = extract(
                plan, json.loads(line, object_pairs_hook=unique), seen, observations)
            require(heights.setdefault(block, height) == height, "reused block hash")
            prior, old_root, earliest = blocks.get(height, (block, root, times["receipt"]))
            require(prior == block and (not root or not old_root or root == old_root),
                    "conflicting block or root")
            blocks[height] = block, root or old_root, min(times["receipt"], earliest)
            groups.setdefault(business, []).append(times)
        except (ValueError, TypeError, KeyError) as exc:
            raise ValueError(f"row {index}: {exc}") from exc
    require(sum(map(len, groups.values())) == len(plan["requests"]), "missing planned requests")
    intervals = []
    previous = None
    for height in sorted(blocks):
        if previous is not None:
            require(height == previous + 1, "missing intermediate height")
            delta = blocks[height][2] - blocks[previous][2]
            require(delta > 0, "non-increasing block observations")
            intervals.append(delta)
        previous = height
    summaries = {k: summarize(v, observations) for k, v in groups.items()}
    return dict(measurement_only=True, cryptography_checked_by_script=False,
                observations_only=observations, plan_sha256=pin, run_id=plan["run_id"],
                source=plan["source"], chain_id=plan["chain_id"],
                first_height=min(blocks), last_height=max(blocks),
                last_block_hash=blocks[max(blocks)][0], last_state_root=blocks[max(blocks)][1],
                scope="single_client_clock", load_pattern=None,
                adjacent_first_receipt_intervals_ns=intervals,
                by_business=summaries,
                stages_by_business={k: stages(v, summaries[k]) for k, v in groups.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("plan", type=Path)
    parser.add_argument("pin")
    parser.add_argument("rows", type=Path)
    parser.add_argument("--observations-only", action="store_true")
    args = parser.parse_args()
    try:
        with args.rows.open(encoding="utf-8-sig") as stream:
            print(json.dumps(measure(args.plan.read_bytes(), args.pin, stream,
                                     args.observations_only), indent=2))
    except (OSError, ValueError, TypeError, KeyError) as error:
        parser.error(str(error))
