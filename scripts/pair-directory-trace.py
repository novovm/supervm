"""Match one sanitized SDK lookup to one directory's journal, without printing session tags."""
import argparse
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

TAG = re.compile(r"ASAS directory-tag (\d+) session=([a-f0-9]{16}) path=(relay|direct|other|unknown)")
STEP = re.compile(r"ASAS directory (\d+) uca-([a-z-]+) (\d+)")
INBOUND = re.compile(
    r"directory inbound (complete|failed|deadline) last=(entry|offer_verified|response_written|"
    r"finished_written|finished_verified|domain_selected|served) elapsed_ms=(\d+) "
    r"verified_ms=(?:None|Some\(\d+\)) path=(?:direct|relay|unknown) "
    r"session=([0-9a-f]{16}|none) response_ms=(?:None|Some\((\d+)\))"
)


def attempts(steps, seed):
    current = None
    for line in steps:
        tag = TAG.fullmatch(line)
        if tag and tag[1] == seed:
            if current:
                yield current
            current = {"tag": tag[2], "path": tag[3]}
            continue
        step = STEP.fullmatch(line)
        if not step or step[1] != seed:
            continue
        name = step[2]
        if name in ("stream", "resume-read", "reopen-silent-offer"):
            if current:
                yield current
            current = None
        elif current and name in ("offer-written", "response-verified", "finished-verified",
                                  "opened", "signed", "timeout"):
            current.setdefault(name, int(step[3]))
    if current:
        yield current


def correlate(steps, seed, journal):
    reads = list(attempts(steps, seed))
    counts = Counter(item["tag"] for item in reads)
    matches = defaultdict(list)
    untagged = 0
    for line in journal:
        line = line.strip()
        if line.startswith("{"):
            line = json.loads(line).get("MESSAGE", "")
        if not isinstance(line, str) or not line.startswith("directory inbound "):
            continue
        row = INBOUND.fullmatch(line)
        if not row or row[4] == "none":
            untagged += 1
        elif row[4] in counts:
            matches[row[4]].append(row)

    result = []
    for read in reads:
        tag = read.pop("tag")
        rows = matches[tag]
        if len(rows) > 1 or counts[tag] != 1:
            read["pair"] = "ambiguous"
        elif not rows:
            read["pair"] = "unmatched"
        else:
            outcome, last, elapsed, _, written = rows[0].groups()
            read.update(pair="matched", server_last=last, server_outcome=outcome,
                        server_ms=int(elapsed), server_write_ms=int(written) if written else None)
            # Neither an outbound write nor a QUIC ACK implies peer authentication.
            if "response-verified" in read:
                read["response"] = "client_verified"
            elif "offer-written" not in read or "timeout" not in read:
                read["response"] = "incomplete_observation"
            elif written is not None:
                read["response"] = "server_wrote_client_timed_out"
            else:
                read["response"] = "server_write_unconfirmed_client_timed_out"
        result.append(read)
    return {"attempts": result, "inbound_without_usable_tag": untagged}


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("lookup", type=Path, help="one SDK report containing steps[]")
    cli.add_argument("seed", help="one-based directory number in this lookup")
    cli.add_argument("journal", type=Path, help="journalctl -o cat or -o json for this directory")
    args = cli.parse_args()
    if not re.fullmatch(r"[1-9]\d*", args.seed):
        cli.error("invalid seed")
    try:
        steps = json.loads(args.lookup.read_text(encoding="utf-8-sig"))["steps"]
        if not isinstance(steps, list) or not all(isinstance(s, str) for s in steps):
            raise ValueError
        with args.journal.open(encoding="utf-8-sig") as source:
            report = correlate(steps, args.seed, source)
    except (OSError, KeyError, ValueError, TypeError, AttributeError):
        cli.error("invalid or unreadable input")
    print(json.dumps(report, indent=2))
    # Exit zero indicates unambiguous matching only, never application readiness.
    return 0 if report["attempts"] and all(
        r["pair"] == "matched" for r in report["attempts"]) else 1


if __name__ == "__main__":
    sys.exit(main())
