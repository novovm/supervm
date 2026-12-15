"""Offline reward-pair proof verification. No authority or HPKE approval."""
import argparse
import ctypes
import hashlib
from pathlib import Path

from verify_h0_pair import check_digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("library_sha256")
    parser.add_argument("frame", type=Path)
    parser.add_argument("statement_sha256", help="pin from independent statement reconstruction")
    parser.add_argument("treasury_epoch", type=int)
    args = parser.parse_args()
    if not 0 < args.treasury_epoch < 2**64:
        raise SystemExit("invalid treasury epoch")
    path = args.library.resolve(strict=True)
    check_digest(path.read_bytes(), args.library_sha256, "AOEM qualification library")
    with args.frame.open("rb") as f:
        statement = f.read(647)
        suite = f.read(32)
        width = f.read(4)
        proof = f.read(27969)
    if len(statement) != 647 or not statement.startswith(b"NVRWD001"):
        raise SystemExit("invalid reward version")
    check_digest(statement, args.statement_sha256, "reward statement")
    if suite != hashlib.sha256(b"NOV-H2-pair-v1/qualification/k13").digest():
        raise SystemExit("invalid suite")
    if width != (27968).to_bytes(4, "big") or len(proof) != 27968:
        raise SystemExit("invalid proof length")
    prior = int.from_bytes(statement[92:100], "big")
    gross = next((v for end, v in [(100, 50), (500, 22), (5000, 12), (10000, 2)] if prior < end), None)
    if not gross or statement[132] != 1:
        raise SystemExit("wrong asset or exhausted issuance")
    for offset, amount in [(133, gross), (181, gross - 1), (430, 1)]:
        if int.from_bytes(statement[offset:offset+16], "big") != amount * 10**9:
            raise SystemExit("incorrect reward amount")
    library = ctypes.CDLL(str(path))
    verify = library.h2_pair_verify_v1
    verify.argtypes = (ctypes.c_char_p, ctypes.c_uint64, ctypes.c_char_p)
    verify.restype = ctypes.c_bool
    if not verify(statement, args.treasury_epoch, proof):
        raise SystemExit("invalid reward proof")
    print("Reward binding verified only. No HPKE, enrollment or issuance approval.")
    print("proof_sha256", hashlib.sha256(proof).hexdigest())


if __name__ == "__main__":
    main()
