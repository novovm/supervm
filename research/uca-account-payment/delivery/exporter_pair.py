"""Paired H3 delivery qualification. No private inputs on disk or command line."""
from pathlib import Path
from secrets import token_bytes
from subprocess import PIPE, Popen
from time import monotonic
import sys

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.asymmetric.x25519 import (
    X25519PrivateKey,
    X25519PublicKey,
)
import psutil
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
from test_vectors import digest, mac
from compare import run, available

KEM = b"HPKE-v1KEM\x00\x20"
SUITE = b"HPKE-v1HPKE\x00\x20\x00\x01\x00\x03"
INFO = (b"novovm.nov.private-note-recovery.v1\0", b"NOV/test/scan/exporter/v1")
TAG = (b"NVNREC01", b"TESTSCAN")
VALUES = (10**9, 47_999_000_000, 1_000_000)


def require(ok):
    if not ok:
        raise ValueError("delivery check failed")


def view(seed):
    prk = mac(b"", KEM + b"dkp_prk" + b"novovm.nov.private-view-key.v1\0" + seed)
    return X25519PrivateKey.from_private_bytes(mac(prk, b"\0\x20" + KEM + b"sk\1"))


def nkc(seed, scope, account):
    key = digest(b"NOVOVM/private-nullifier-seed/v1\0" + scope + account + seed)
    return digest(b"NOVOVM/private-nullifier-key/v1\0" + key)


def schedule(mode, dh, enc, pk, scope):
    prk = mac(b"", KEM + b"eae_prk" + dh)
    shared = mac(prk, b"\0\x20" + KEM + b"shared_secret" + enc + pk + b"\1")
    ctx = (
        b"\0"
        + mac(b"", SUITE + b"psk_id_hash")
        + mac(b"", SUITE + b"info_hash" + INFO[mode])
    )
    secret = mac(shared, SUITE + b"secret")
    key = mac(secret, b"\0\x20" + SUITE + b"key" + ctx + b"\1")
    nonce = mac(secret, b"\0\x0c" + SUITE + b"base_nonce" + ctx + b"\1")[:12]
    blind = None
    if mode:
        exp = mac(secret, b"\0\x20" + SUITE + b"exp" + ctx + b"\1")
        blind = mac(
            exp, b"\0\x20" + SUITE + b"secNOV/test/scan/note-blind/v1" + scope + b"\1"
        )
    return ChaCha20Poly1305(key), nonce, blind


def commitments(scope, account, amount, blind, nk, wire):
    owner = digest(b"NOVOVM/private-note-owner/v1\0" + account)
    recovery = digest(b"NOVOVM/private-recovery/v1\0" + wire)
    note = digest(
        b"NOVOVM/private-note/v2\0" + scope + owner + amount + blind + recovery + nk
    )
    return owner, note + recovery


def send(mode, scope, account, atoms, epoch, pk, nk, wrong_blind=False):
    # No recipient private key. Never reuse an ephemeral across profiles.
    sk = X25519PrivateKey.generate()
    enc = sk.public_key().public_bytes_raw()
    dh = sk.exchange(X25519PublicKey.from_public_bytes(pk))
    aead, nonce, blind = schedule(mode, dh, enc, pk, scope)
    if blind is None or wrong_blind:
        blind = token_bytes(32)
    amount = atoms.to_bytes(16, "big")
    body = account + amount + blind
    wire = TAG[mode] + enc + aead.encrypt(nonce, body[1:49] if mode else body, scope)
    owner, pair = commitments(scope, account, amount, blind, nk, wire)
    claim = digest(b"NVVK\2" + scope + account + epoch.to_bytes(8, "big") + pk + nk)
    hidden = digest(b"NOV/payment-view/v1\0" + claim + blind)
    secret = body + dh + enc + pk + nk + sk.private_bytes_raw()
    prefix = bytes(8) + scope
    return (
        prefix + epoch.to_bytes(16, "big") + amount + owner + claim + pair + secret,
        prefix + hidden + pair,
        wire,
    )


def restore(mode, seed, scope, wire, pair):
    require(wire.startswith(TAG[mode]) and len(wire) == (137, 104)[mode])
    sk = view(seed)
    enc = wire[8:40]
    dh = sk.exchange(X25519PublicKey.from_public_bytes(enc))
    aead, nonce, blind = schedule(
        mode, dh, enc, sk.public_key().public_bytes_raw(), scope
    )
    plain = aead.decrypt(nonce, wire[40:], scope)
    body = b"\x20" + plain + blind if mode else plain
    account, amount = body[:33], body[33:49]
    nk = nkc(seed, scope, account)
    require(commitments(scope, account, amount, body[49:], nk, wire)[1] == pair)
    return account, int.from_bytes(amount, "big")


def check(exe, frame, expected, reject=False):
    require(len(frame) == 147792)
    require(
        all(frame[i * 49264 : i * 49264 + 144] == row for i, row in enumerate(expected))
    )
    with Popen([exe, "verify-stream"], stdin=PIPE, stdout=PIPE) as p:
        for label in ("cold", "warm", "repeat"):
            start = monotonic()
            p.stdin.write(frame)
            p.stdin.flush()
            answer = p.stdout.readline()
            if reject:
                require(not answer and p.wait() == 1)
                return
            require(answer == b"verified\n")
            print(label, "verify_ms", round(1000 * (monotonic() - start), 3))
        print("verify_peak_wset", psutil.Process(p.pid).memory_info().peak_wset)
        changed = bytearray(frame)
        changed[49264 + 112] ^= 1
        p.stdin.write(changed)
        p.stdin.close()
        require(not p.stdout.read() and p.wait() == 1)


def main(exes, parallel):
    scope = (7).to_bytes(8, "big") + token_bytes(32)
    seeds = [token_bytes(32) for _ in VALUES]
    accounts = [b"\x20" + token_bytes(32) for _ in VALUES]
    inputs = [
        (
            scope,
            a,
            v,
            i + 1,
            view(seed).public_key().public_bytes_raw(),
            nkc(seed, scope, a),
        )
        for i, (a, v, seed) in enumerate(zip(accounts, VALUES, seeds))
    ]
    print(
        "shared_inputs_digest",
        digest(
            b"".join(
                a + v.to_bytes(16, "big") + pk + nk for _, a, v, _, pk, nk in inputs
            )
            + scope
        ).hex(),
    )
    frames = []
    for mode, exe in enumerate(exes):
        print("profile", TAG[mode].decode(), "sha256", digest(exe.read_bytes()).hex())
        rows = [send(mode, *args) for args in inputs]
        payload = b"".join(row[0] for row in rows)
        expected = [row[1] for row in rows]
        frame, peak = run(exe, "prove", payload)
        check(exe, frame, expected)
        frames.append((frame, expected))
        for i, (_, row, wire) in enumerate(rows):
            require(
                restore(mode, seeds[i], scope, wire, row[-64:])
                == (accounts[i], VALUES[i])
            )
            try:
                restore(mode, seeds[(i + 1) % 3], scope, wire, row[-64:])
            except InvalidTag:
                continue
            raise ValueError("wrong recipient")
        print("offline_recovery=3 wrong_key_rejections=3 changed_digest_rejected=1")
        if parallel and available() >= 4 * peak:
            extra, _ = run(exe, "bench-parallel", payload)
            check(exe, extra, expected)
    check(exes[0], *frames[1], reject=True)
    check(exes[1], *frames[0], reject=True)
    print("cross_suite_rejections=2")
    # Construct a valid AEAD and recompute both public commitments under
    # a different blind. Only the exporter equality should reject this.
    bad = send(1, *inputs[0], wrong_blind=True)[0] + payload[449:]
    with Popen([exes[1], "prove"], stdin=PIPE, stdout=PIPE) as proc:
        out, _ = proc.communicate(bad)
        require(proc.returncode == 1 and not out)
    print("inconsistent_blind_rejected=1")


if __name__ == "__main__":
    main(
        [Path(sys.argv[i]).resolve(strict=True) for i in (1, 2)],
        "--parallel" in sys.argv,
    )
