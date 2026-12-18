"""Exercise the public SUPERVM binding against a trusted FullMax DLL.

Run after daily-rust.ps1 test aoem-bindings. Pass the unit-test binary
and the absolute path of the library. No wallet or payment credentials.
"""
import argparse
import hashlib
import math
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from cryptography.hazmat.primitives.asymmetric import rsa


def vector():
    # Independent randomized Paillier arithmetic only. Never load user keys.
    parts = rsa.generate_private_key(public_exponent=65537, key_size=3072).private_numbers()
    n = parts.public_numbers.n
    exponent = math.lcm(parts.p - 1, parts.q - 1)
    square = n * n
    values = [10**9, 10**6, 2**128 - 1 - 10**9 - 10**6]
    rows = []
    for m in values:
        while True:
            r = secrets.randbelow(n - 1) + 1
            if math.gcd(n, r) == 1:
                break
        rows.append((1 + n * m) * pow(r, n, square) % square)
    total = math.prod(rows) % square
    if (pow(total, exponent, square) - 1) // n * pow(exponent, -1, n) % n != sum(values):
        raise RuntimeError("reference decrypt failed")
    return n.to_bytes(384, "big") + b"".join(
        x.to_bytes(768, "big") for x in [*rows, total]
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("library", type=Path)
    args = parser.parse_args()
    lib = args.library.resolve(strict=True)
    print("library sha256", hashlib.sha256(lib.read_bytes()).hexdigest(), flush=True)
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "public.bin"
        path.write_bytes(vector())
        env = dict(os.environ, NOVOVM_AOEM_TEST_LIBRARY=str(lib),
                   NOVOVM_PRODUCT_VECTOR=str(path))
        test = "public_product::real_encrypted_income_product"
        result = subprocess.run(
            [str(args.binary.resolve(strict=True)), "--ignored", "--exact", test],
            env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        print(result.stdout.decode(errors="replace"))
        if result.returncode or b"1 passed; 0 failed" not in result.stdout:
            raise SystemExit("product runtime gate failed")


if __name__ == "__main__":
    main()
