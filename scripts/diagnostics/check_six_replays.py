"""Read only sealed offline UCA32 wire files. No proof, ledger or asset admission."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import sys

qualification = runpy.run_path(str(Path(__file__).with_name("check-six-qualification.py")))
check_wire = qualification["check_wire"]
exact = qualification["exact"]
require = qualification["require"]


def audit(directories):
    """Compare native replay keys across the corpus, including different parents.

    This is a transient diagnostic, never a substitute for authenticated tree
    reads. The one-time key is tracked separately for wallet privacy.
    """
    domain = None
    packets, effects, nullifiers, notes, keys = (set() for _ in range(5))
    count = 0
    for directory in directories:
        header = exact(directory / "header.bin", 547)
        packet = exact(directory / "offline-only.nvnpay", 34708)
        check_wire(packet, header)
        chain = header[112:152]
        require(chain[:8] != bytes(8) and chain[8:] != bytes(32), "missing chain domain")
        if domain is None:
            domain = chain
        require(chain == domain, "mixed chain domains")
        # private_nov.rs::private_state_key uses only the type, chain, genesis
        # and identifier. Neither proof randomness nor a new anchor resets it.
        nullifier = header[256:288]
        require(nullifier != bytes(32), "missing nullifier")
        nullifiers.add(nullifier)
        for start in (288, 352, 416):
            commitment = header[start:start + 32]
            require(commitment != bytes(32), "missing commitment")
            notes.add(commitment)
        keys.add(header[80:112])
        effects.add(header[16:48])
        packets.add(hashlib.sha256(packet).digest())
        count += 1
    require(count > 0, "empty corpus")
    return dict(packet_count=count, distinct_packets=len(packets),
                distinct_public_digests=len(effects), distinct_nullifiers=len(nullifiers),
                distinct_output_commitments=len(notes), distinct_one_time_keys=len(keys),
                repeated_nullifiers=count-len(nullifiers),
                repeated_output_commitments=3*count-len(notes),
                repeated_one_time_keys=count-len(keys),
                wire_only=True, proof_checked=False, ledger_checked=False,
                asset_admission=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directories", nargs="+", type=Path)
    result = audit(parser.parse_args().directories)
    print(json.dumps(result))
    if any(result[name] for name in (
            "repeated_nullifiers", "repeated_output_commitments", "repeated_one_time_keys")):
        return 1
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        print(str(error) if isinstance(error, ValueError) else "unavailable input", file=sys.stderr)
        sys.exit(2)
