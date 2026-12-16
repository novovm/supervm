"""Independent sender oracle. Ephemeral qualification inputs in memory only."""
from hashlib import sha256
import hmac
import secrets
import subprocess
import sys
from time import monotonic
from pathlib import Path
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305


def digest(data):
    return sha256(data).digest()


def mac(key, data):
    return hmac.digest(key, data, "sha256")


def vector(aad, atoms, epoch):
    sk = X25519PrivateKey.generate()
    recipient = X25519PrivateKey.generate()
    pk = recipient.public_key().public_bytes_raw()
    enc = sk.public_key().public_bytes_raw()
    dh = sk.exchange(recipient.public_key())
    kem = b"HPKE-v1KEM\x00\x20"
    prk = mac(b"", kem + b"eae_prk" + dh)
    shared = mac(prk, b"\x00\x20" + kem + b"shared_secret" + enc + pk + b"\1")
    suite = b"HPKE-v1HPKE\x00\x20\x00\x01\x00\x03"
    ctx = (b"\0" + mac(b"", suite + b"psk_id_hash")
           + mac(b"", suite + b"info_hashnovovm.nov.private-note-recovery.v1\0"))
    secret = mac(shared, suite + b"secret")
    key = mac(secret, b"\x00\x20" + suite + b"key" + ctx + b"\1")
    nonce = mac(secret, b"\x00\x0c" + suite + b"base_nonce" + ctx + b"\1")[:12]
    nk, blind = secrets.token_bytes(32), secrets.token_bytes(32)
    account = b"\x20" + secrets.token_bytes(32)
    amount = atoms.to_bytes(16, "big")
    body = account + amount + blind
    epoch = epoch.to_bytes(8, "big")
    owner = digest(b"NOVOVM/private-note-owner/v1\0" + account)
    claim = digest(b"NVVK\2" + aad + account + epoch + pk + nk)
    encrypted = ChaCha20Poly1305(key).encrypt(nonce, body, aad)
    recovery = digest(b"NOVOVM/private-recovery/v1\0NVNREC01" + enc + encrypted)
    note = digest(b"NOVOVM/private-note/v2\0" + aad + owner + amount + blind + recovery + nk)
    hidden = digest(b"NOV/payment-view/v1\0" + claim + blind)
    witness = body + dh + enc + pk + nk + sk.private_bytes_raw()
    scope = bytes(8) + aad
    return (scope + bytes(8) + epoch + amount + owner + claim + note + recovery + witness,
            scope + hidden + note + recovery)


if __name__ == "__main__":
    exe = Path(sys.argv[1]).resolve(strict=True)
    aad = secrets.token_bytes(40)
    cases = [vector(aad, v, i+1) for i, v in enumerate([10**9, 47999000000, 1000000])]
    payload = b"".join(x for x, _ in cases)
    start = monotonic()
    data = subprocess.check_output([exe, "prove"], input=payload)
    print("prover_ms", round(1000*(monotonic()-start), 3))
    print("proof_bundle_digest", sha256(data).hexdigest())
    assert len(data) == 3 * 49264
    for i, (_, expected) in enumerate(cases):
        assert data[i*49264:i*49264+144] == expected
    assert subprocess.check_output([exe, "verify"], input=data) == b"verified\n"
    if "--stream" in sys.argv[2:]:
        with subprocess.Popen([exe, "verify-stream"], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            for label in ("cold", "hot", "repeat"):
                start = monotonic()
                proc.stdin.write(data)
                proc.stdin.flush()
                if proc.stdout.readline() != b"verified\n":
                    raise ValueError("missing verification response")
                print(label, round(1000*(monotonic()-start), 3))
            invalid = bytearray(data)
            invalid[-1] ^= 1
            proc.stdin.write(invalid)
            proc.stdin.close()
            if proc.stdout.read() or proc.wait(timeout=60) != 1:
                raise ValueError("bad trailing frame accepted")
            print("stream mutation rejected")
    for i in (48, 49264+80, 2*49264+112, 1000):
        bad = bytearray(data)
        bad[i] ^= 1
        result = subprocess.run([exe, "verify"], input=bad, capture_output=True)
        assert result.returncode == 1 and not result.stdout
    print("3 deliveries verified; 4 mutations rejected")
