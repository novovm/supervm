"""Import a complete deployment-owner-pinned set into an existing fleet watcher.

Run from a protected installation alongside novovm-upgrade.py. The site and
per-host digests must come from independent review, never from the inbox.
Without --publish only verifies. This command never starts a validator job.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import stat
import subprocess
import sys
import tempfile

here = Path(__file__).resolve().parent
tool = here / "novovm-upgrade.py"
u = runpy.run_path(str(tool))
read, require = u["read"], u["require"]


def collect(entries, staging, members):
    ids = {u["validator_id"](member) for member in members}
    require(len(entries) == len(ids) == len(members), "Expected one receipt per validator")
    received = {}
    for pin, name in entries:
        path = Path(name)
        info = u["verify"].plain(path)
        require(stat.S_ISREG(info.st_mode) and info.st_size <= 8192, "Invalid receipt file")
        with path.open("rb") as stream:
            raw = stream.read(8193)
        require(len(raw) == info.st_size and hashlib.sha256(raw).hexdigest() == pin.lower(),
                "Receipt differs from the approved digest")
        row = u["verify"].load_json(raw)
        signer = row["validator_id"]
        subject = row["subject_sha256"]
        require(signer in ids and signer not in received and re.fullmatch("[a-f0-9]{64}", subject),
                "Unexpected validator, duplicate or invalid subject")
        staged = staging / f"{subject}-{signer}.json"
        u["durable"](staged, raw)
        received[signer] = staged
    return received


def stable(row):
    # Original prepare and the watcher have different arrival snapshots.
    return {k: v for k, v in row.items() if k not in ("waiting_for", "fleet_state")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", required=True, type=Path)
    parser.add_argument("--site-sha256", required=True)
    parser.add_argument("--receipt", nargs=2, action="append", required=True, metavar=("SHA256", "FILE"))
    parser.add_argument("--publish", action="store_true")
    args = parser.parse_args()
    require(u["digest"](args.site) == args.site_sha256.lower(), "Changed local site")
    site = read(args.site)
    cfg = u["original"](site)
    members = cfg["genesis"]["validators"]
    head = u["progress"](site)
    folder = u["checked_folder"](Path(site["fleet_receipts"]))
    plan = read(here / "novovm-v17.json")
    rid = plan["release"]
    root = Path(site["root"]) / rid
    with tempfile.TemporaryDirectory(dir=folder.parent) as tmp:
        stage = Path(tmp)
        incoming = collect(args.receipt, stage, members)
        issued = u["validate_issuer"](site, plan, root)
        proc = subprocess.run([sys.executable, "-IB", tool, "prepare", "--site", args.site],
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, check=True)
        local = u["verify"].load_json(proc.stdout)
        require(local["validator_id"] == site["validator_id"] and local["height"] == head["height"] + 1
                and local["release"] == rid and local["notified"] is False, "Local preparation changed")

        def missing(directory):
            return u["fleet_ready"](directory, members, issued, rid, local, local)

        require(not missing(stage), "Incomplete fleet")
        outstanding = missing(folder)
        for signer, src in incoming.items():
            if signer not in outstanding:
                require(stable(read(folder / src.name)) == stable(read(src)), "Conflicting original")
        for signer in outstanding:
            require(u["digest"](args.site) == args.site_sha256.lower()
                    and u["original"](site) == cfg and u["progress"](site) == head,
                    "Site or parent changed before delivery")
            if args.publish:
                src = incoming[signer]
                os.link(src, folder / src.name)
                u["sync_dir"](folder)
        remaining = missing(folder)
        require(not args.publish or not remaining, "Incomplete delivery")
        print(json.dumps(dict(subject=local["subject_sha256"], verified=len(incoming),
                              delivered=len(outstanding) - len(remaining), missing=remaining)))


if __name__ == "__main__":
    main()
