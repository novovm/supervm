"""Offline analysis of native_product_load artifacts, never a release gate (Python 3.10+)."""
import argparse
import json
from pathlib import Path
from statistics import correlation, mean, median


def require(condition, what):
    if not condition:
        raise ValueError(what)


def write_means(root, peers, heights):
    # Historical meta39 emits one record per submit. Only include create,
    # never cold restart. An absent probe must not become a zero-time write.
    advances, other = [0] * heights, [0] * heights
    samples = 0
    for peer in range(peers):
        seen = set()
        for path in root.glob(f"create-{peer}-*.log"):
            with path.open(encoding="utf-8") as stream:
                for line in stream:
                    if not line.startswith("meta39 "):
                        continue
                    _, pid, h, op, pairs, size, pre, pack, atomic, post = line.split()
                    height = int(h)
                    require(0 < height <= heights and int(atomic) >= 0, "invalid probe")
                    require(op in {"proposal", "prevote", "precommit", "decision", "height"},
                            "unknown journal operation")
                    if op in {"decision", "height"}:
                        require((height, op) not in seen, "duplicate decision or advance")
                        seen.add((height, op))
                    totals = advances if op == "height" else other
                    totals[height - 1] += int(atomic)
                    samples += 1
        require(len(seen) == 2 * heights, f"incomplete probe on node {peer}")
    return {
        "calls": samples,
        "total_atomic_ms": (sum(advances) + sum(other)) / 1e6,
        "same_height_ms": [(a + b) / peers / 1e6 for a, b in zip(advances[1:], other[1:])],
        "prior_advance_ms": [(a + b) / peers / 1e6 for a, b in zip(advances, other[1:])],
    }


def analyze(root, probe):
    report = json.loads((root / "report.json").read_bytes())
    rows = json.loads((root / "observations.json").read_bytes())
    peers, batch = report["real_processes"], report["batch_size"]
    require(report["passed"] and report["cold_recovery_pass"] and peers == 4 and
            report["account_amount_and_receipt_fee_conservation"] and
            report["receipt_nonce_sequence_verified"], "incomplete benchmark")
    require(len(rows) == report["transactions"] == report["counts"]["successful_transactions"]
            and len(rows) % batch == 0 and report["window"] % batch == 0, "invalid load shape")
    depth = report["window"] // batch
    require(len(rows) // batch > depth > 0, "no window refill")
    starts, ends, spread = [], [], []
    for offset in range(0, len(rows), batch):
        group = rows[offset:offset + batch]
        height = len(starts) + 1
        start = group[0]["first_submit_us"]
        for row in group:
            receipt = row["receipt"]["Finalized"]
            stamps = row["receipt_query_observed_us"]
            require(receipt["success"] and receipt["height"] == height and
                    row["first_submit_us"] == start and len(stamps) == peers and
                    all(t >= start for t in stamps), "not one ordered batch per height")
        times = [max(row["receipt_query_observed_us"][i] for row in group) for i in range(peers)]
        starts.append(start)
        ends.append(max(times))
        spread.append(max(times) - min(times))
    require(ends == sorted(ends) and ends[0] == report["first_height_all_receipt_queries_observed_us"]
            and ends[-1] - starts[0] == round(report["elapsed_seconds"] * 1e6),
            "observation timeline differs from report")
    refill = [s - e for s, e in zip(starts[depth:], ends)]
    require(min(refill) >= 0, "window is not aligned to full batches")
    gaps = [(e - prev) / 1e3 for prev, e in zip(ends, ends[1:])]
    result = dict(first_ms=(ends[0] - starts[0]) / 1e3, mean_gap_ms=mean(gaps),
                  median_gap_ms=median(gaps), median_node_spread_us=median(spread),
                  median_refill_us=median(refill), max_refill_us=max(refill), gaps_ms=gaps)
    if probe:
        stats = write_means(root, peers, len(ends))
        for key in ("same_height_ms", "prior_advance_ms"):
            stats[key + "_pearson"] = correlation(gaps, stats[key])
        pairs = sorted(zip(stats["prior_advance_ms"], gaps))
        size = (len(pairs) + 3) // 4
        for label, part in (("low", pairs[:size]), ("high", pairs[-size:])):
            stats[label] = dict(n=size, atomic_ms=mean(x for x, y in part),
                                gap_ms=mean(y for x, y in part))
        result["meta39"] = stats
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--meta39", action="store_true", help="require historical atomic write probe")
    args = parser.parse_args()
    print(json.dumps(analyze(args.directory, args.meta39), indent=2))
