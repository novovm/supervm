"""Read E QA14 or observed SDK evidence. Times in milliseconds, nearest-rank P95."""
import json
import math
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def duration(value):
    if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
        raise ValueError("invalid measurement")
    return value


def stats(samples):
    a = sorted(samples)
    out = dict(count=len(a))
    if a:
        out.update(min=a[0], median=statistics.median(a),
                   p95=a[math.ceil(.95 * len(a)) - 1], max=a[-1])
    return out


def summarize(data):
    runs = data["runs"]
    if not runs or len({row["run"] for row in runs}) != len(runs):
        raise ValueError("empty or duplicate rounds")
    for name in ("tx_packets_generation", "tx_packets_backup"):
        if duration(data[name]) != 0:
            raise ValueError("unexpected paused traffic")
    buckets = defaultdict(list)
    rejected = defaultdict(int)
    for row in runs:
        group = row.get("temperature", "unclassified")
        if group not in ("cold", "hot", "unclassified"):
            raise ValueError("unknown temperature")
        for name in {"all", group}:
            buckets[name].append(row)
            for key in ("first_verified_ms", "business_ready_ms", "uca_device_ms"):
                if row.get(key) is not None:
                    duration(row[key])
            if row.get("first_verified_ms") is None:
                rejected[name] += 1
    result = {}
    for name, rows in sorted(buckets.items()):
        series = defaultdict(list)
        failures = attempts = 0
        for row in rows:
            for key in ("first_verified_ms", "business_ready_ms", "uca_device_ms"):
                if row.get(key) is not None:
                    series[key].append(row[key])
            for attempt in row.get("sdk_attempts", []):
                if attempt["unit"] != "us" or attempt["version"] != 1:
                    raise ValueError("unsupported SDK timing")
                events = attempt["events"]
                if not events or events[-1][0] != ("sdk_return" if attempt["ok"] else "sdk_error"):
                    raise ValueError("incomplete trace")
                attempts += 1
                failures += int(not attempt["ok"])
                prev = 0
                for event, us in events:
                    if duration(us) < prev:
                        raise ValueError("non-monotonic trace")
                    prev = us
                    series["offset_ms/" + event].append(us / 1000)
            if "sdk_attempts" not in row:
                for _, status in row["calls"]:
                    attempts += 1
                    failures += int(status != "first_certified_read")
        result[name] = dict(rounds=len(rows), sdk_attempts=attempts,
                            attempt_failure_rate=failures / attempts if attempts else None,
                            verified_failure_rate=rejected[name] / len(rows),
                            series={k: stats(v) for k, v in sorted(series.items())})
    return result


if __name__ == "__main__":
    print(json.dumps(summarize(json.loads(Path(sys.argv[1]).read_text(encoding="utf-8-sig"))),
                     indent=2))
