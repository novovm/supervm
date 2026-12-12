"""Compare four protected inventory exports, without contacting any host or signing."""
import argparse
import json
import re
import time
from hashlib import sha256
from pathlib import Path

if __name__ != "_lab_embedded":
    from preflight_isolated_peers import check as check_peers

SUITES = {
    "AONK1302": (5, "NOVOVM/asset/NOV-note-delegated-spend/k13-uca32-offline/v2"),
    "AONK1306": (6, "NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-RESEARCH-SIX-V1"),
}
SHARED = ("program", "launcher", "peers", "roster", "chain", "parent", "rules", "session",
          "statement", "binding")
LOCAL = ("domain", "tls_cert", "tls_spki", "state_pin", "payment_pin", "approval_file")


def require(ok):
    if not ok:
        raise ValueError("inconsistent or incomplete lab inventory")


def unique(items):
    result = dict(items)
    require(len(result) == len(items))
    return result


def parse(raw):
    require(len(raw) <= 16384)
    return json.loads(raw.decode("ascii"), object_pairs_hook=unique)


def fields(value, names):
    require(type(value) is dict and set(value) == set(names))


def digest(value):
    require(type(value) is str and re.fullmatch("[0-9a-f]{64}", value) and value != "0" * 64)


def program_pin():
    # Same LF normalization as Linux read_statement().
    raw = Path(__file__).with_name("hidden_query_joint.sha256").read_bytes()
    return sha256(b"".join(line + b"\n" for line in raw.splitlines())).hexdigest()


def review(raw_plan, external_pin, peers, exports, now, *, compiled_program=None):
    digest(external_pin)
    require(sha256(raw_plan).hexdigest() == external_pin)
    plan = parse(raw_plan)
    fields(plan, ("from_utc", "until_utc", "lab_subnet", "common", "seats"))
    require(type(plan["from_utc"]) is int and type(plan["until_utc"]) is int)
    require(0 < plan["from_utc"] <= now < plan["until_utc"])
    require(type(plan["lab_subnet"]) is str)
    common = plan["common"]
    fields(common, (*SHARED, "mode", "frame", "depth", "context"))
    require(common["mode"] == "U32Q-unsigned-only")
    require(type(common["frame"]) is str and common["frame"] in SUITES)
    require(type(common["depth"]) is int)
    require((common["depth"], common["context"]) == SUITES[common["frame"]])
    for name in SHARED:
        digest(common[name])
    require(common["program"] == (compiled_program if compiled_program is not None else program_pin()))
    check_peers(peers, common["peers"], plan["lab_subnet"])
    seats = plan["seats"]
    require(type(seats) is list and len(seats) == len(exports) == 4)
    for seat in seats:
        fields(seat, LOCAL)
        for value in seat.values():
            digest(value)
    for name in LOCAL:
        require(len({seat[name] for seat in seats}) == 4)

    for i, (seat, raw, endpoint) in enumerate(zip(seats, exports, peers.splitlines(), strict=True)):
        report = parse(raw)
        fields(report, ("party", "plan", "endpoint", "common", "local", "mirror", "trust"))
        require(type(report["party"]) is int and report["party"] == i)
        require(report["plan"] == external_pin and report["local"] == seat)
        require(report["endpoint"] == sha256(endpoint).hexdigest())
        require(report["trust"] == [s["tls_cert"] for s in seats])
        require(report["mirror"] == seats[(i+1) % 4]["payment_pin"])
        observed = report["common"]
        require(observed == common and type(observed["depth"]) is int)


def read(path, limit=16384):
    with path.open("rb") as f:
        return f.read(limit + 1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--approved-sha256", required=True)
    parser.add_argument("--peers", type=Path, required=True)
    parser.add_argument("--reports", type=Path, nargs=4, required=True)
    args = parser.parse_args()
    try:
        review(read(args.plan), args.approved_sha256, read(args.peers, 1024),
               [read(path) for path in args.reports], int(time.time()))
    except (OSError, ValueError, RecursionError):
        parser.error("offline inventory mismatch; no execution permitted")
    print("Offline consistency only. No host authenticated. No launch or admission authorized.")
