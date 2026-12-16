"""Negative delivery vectors. Ephemeral test inputs, no node access."""
from pathlib import Path
import sys
from subprocess import PIPE, Popen
from exporter_pair import (
    VALUES,
    commitments,
    digest,
    nkc,
    require,
    send,
    token_bytes,
    view,
)


def rejected(exe, first, rest):
    require(len(first) == 449 and len(rest) == 898)
    with Popen([exe, "prove"], stdin=PIPE, stdout=PIPE, stderr=PIPE) as proc:
        out, err = proc.communicate(first + rest)
        require(
            proc.returncode == 1
            and not out
            and b"delivery keygen_pk_us=" in err
            and b"panicked" not in err
            and b"delivery prove_us=" not in err
        )


def main(exe):
    print("profile TESTSCAN", digest(exe.read_bytes()).hex())
    scope = (7).to_bytes(8, "big") + token_bytes(32)
    account = b"\x20" + token_bytes(32)
    seed = token_bytes(32)
    key = view(seed).public_key().public_bytes_raw()
    nk = nkc(seed, scope, account)
    amount = VALUES[0].to_bytes(16, "big")
    rest = bytearray()
    for i in (1, 2):
        other = b"\x20" + token_bytes(32)
        secret = token_bytes(32)
        rest.extend(
            send(
                1,
                scope,
                other,
                VALUES[i],
                i + 1,
                view(secret).public_key().public_bytes_raw(),
                nkc(secret, scope, other),
            )[0]
        )

    # Real DH, valid AEAD and matching note for the wrong view key.
    # Substitute only the intended NVVK digest, as checked by a holder
    # with the authenticated grant. No claim of on-chain grant membership.
    other_key = view(token_bytes(32)).public_key().public_bytes_raw()
    wrong, _, _ = send(1, scope, account, VALUES[0], 1, other_key, nk)
    claim = digest(b"NVVK\2" + scope + account + (1).to_bytes(8, "big") + key + nk)
    require(claim != wrong[112:144])
    rejected(exe, wrong[:112] + claim + wrong[144:], rest)
    print("wrong_encryption_key_for_fixed_claim rejected")

    # Both note and recovery digests agree with the corrupted tag.
    original, _, wire = send(1, scope, account, VALUES[0], 1, key, nk)
    bad = wire[:-1] + bytes([wire[-1] ^ 1])
    _, pair = commitments(scope, account, amount, original[257:289], nk, bad)
    require(pair != original[144:208])
    rejected(exe, original[:144] + pair + original[208:], rest)
    print("bad_tag_with_recomputed_commitments rejected")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
