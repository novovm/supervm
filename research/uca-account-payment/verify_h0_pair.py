"""Verify an isolated H0 binding vector. Never authorize issuance or spending."""
import argparse
import ctypes
import hashlib
from pathlib import Path


def check_digest(body, expected, label):
    if hashlib.sha256(body).hexdigest() != expected.lower():
        raise SystemExit(f"{label} pin mismatch")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("library_sha256")
    parser.add_argument("vector", type=Path)
    parser.add_argument("statement_sha256", help="independently reviewed public candidate pin")
    args = parser.parse_args()
    path = args.library.resolve(strict=True)
    check_digest(path.read_bytes(), args.library_sha256, "AOEM qualification library")
    with args.vector.open("rb") as source:
        public = source.read(603)
        proof = source.read(27969)
    if len(public) != 603 or len(proof) != 27968:
        raise SystemExit("wrong vector length")
    check_digest(public, args.statement_sha256, "H0 statement")
    if public[40] != 1 or int.from_bytes(public[41:57], "big") != 200_000_000 * 10**9:
        raise SystemExit("wrong asset or total")
    library = ctypes.CDLL(str(path))
    verify = library.h0_pair_verify_v1
    verify.argtypes = (ctypes.c_char_p, ctypes.c_char_p)
    verify.restype = ctypes.c_bool
    if not verify(public, proof):
        raise SystemExit("invalid pair proof")
    # Exercise the exported verifier itself after a successful proof. These
    # mutations keep the ABI widths and never touch the reviewed fixture.
    for field, offset in (("chain", 7), ("genesis", 8), ("total", 56),
                          ("state root", 57), ("declaration", 89)):
        changed = bytearray(public)
        changed[offset] ^= 1
        if verify(bytes(changed), proof):
            raise SystemExit(f"accepted changed H0 {field}")
    changed = bytearray(proof)
    changed[len(proof) // 2] ^= 1
    if verify(public, bytes(changed)):
        raise SystemExit("accepted changed H0 proof")
    if not verify(public, proof):
        raise SystemExit("valid H0 pair rejected after negative checks")
    print("H0 verifier rejected 5 statement mutations and 1 proof mutation")
    print("H0 pair binding verified (no HPKE correctness or issuance approval)")
    print("proof_sha256", hashlib.sha256(proof).hexdigest())


if __name__ == "__main__":
    main()
