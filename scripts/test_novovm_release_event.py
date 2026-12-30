"""Offline regression checks using the operator's existing local receipts only."""
from pathlib import Path
import argparse
import runpy
import tempfile

u = runpy.run_path(str(Path(__file__).with_name("novovm-upgrade.py")))
read = u["read"]
args = argparse.ArgumentParser()
args.add_argument("--site", required=True, type=Path)
args.add_argument("--local", required=True, type=Path)
args.add_argument("--peer", required=True, type=Path)
options = args.parse_args()
site = read(options.site)
cfg = u["original"](site)
plan = read(Path(__file__).with_name("novovm-v17.json"))
release = plan["release"]
issued = u["validate_issuer"](site, plan, Path(site["root"]) / release)
local, peer = read(options.local), read(options.peer)
members = cfg["genesis"]["validators"]
signers = {u["validator_id"](x) for x in members}
expected = signers - {local["validator_id"], peer["validator_id"]}
if len(expected) != len(signers) - 2:
    raise ValueError("Use two distinct original validators")

with tempfile.TemporaryDirectory() as work:
    folder = Path(work).resolve()

    def check():
        return u["fleet_ready"](folder, members, issued, release, local, local)

    def path(receipt):
        return folder / (local["subject_sha256"] + "-" + receipt["validator_id"] + ".json")

    path(local).write_bytes(options.local.read_bytes())
    path(peer).write_bytes(options.peer.read_bytes())
    if check() != sorted(expected):
        raise ValueError("Wrong missing validators")
    for change in (dict(height=local["height"] + 1), dict(validator_id=local["validator_id"]),
                   dict(release=""), dict(subject_sha256=""), dict(notified=True),
                   dict(missing=["outbox"]), dict(node_sha256="00" * 32),
                   dict(fleet_state="reconcile_existing_event")):
        path(peer).write_bytes(u["encode"]({**peer, **change}))
        try:
            check()
        except ValueError:
            continue
        raise ValueError(f"Accepted inconsistent field {next(iter(change))}")
    print("PASS original receipts and eight rejected mutations, isolated from confirmation jobs")
