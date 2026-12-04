"""Check the two retained controller signatures with OpenSSL 3.5+.

This reproducer accepts only the public AOEM controller vector named below.
It does not load a private key, contact a node or generate a signature.
"""
import argparse
import hashlib
import json
import subprocess
import tempfile
from pathlib import Path

FIXTURE_HASH = "4194b261a4cf2dbb38ee7951b11a82446ef0046ea1461cd8e67be18c22b659c2"
CONTEXT = b"NOVOVM/asset/NOV-private-spend/v1"
NODE_DOMAIN = b"novovm-state-patricia-v1:node\0"


def sha(data):
    return hashlib.sha256(data).digest()


def shake(data):
    return hashlib.shake_256(data).digest(64)


def page_root(raw_key, record, path):
    key = sha(b"novovm-state-patricia-v1:key\0" + len(raw_key).to_bytes(8, "big") + raw_key)
    value = sha(NODE_DOMAIN + b"\x01" + key + len(record).to_bytes(2, "big") + record)
    previous = 256
    for start in range(0, len(path), 34):
        slot = path[start:start + 34]
        if slot == bytes(34):
            continue
        present, bit = slot[:2]
        if present != 1 or bit >= previous:
            raise ValueError("unexpected public fixture path")
        previous = bit
        split = 1 << (255 - bit)
        integer_key = int.from_bytes(key, "big")
        prefix = (integer_key & -(2 * split)).to_bytes(32, "big")
        sibling = slot[2:]
        children = sibling + value if integer_key & split else value + sibling
        value = sha(NODE_DOMAIN + b"\x02" + bit.to_bytes(2, "big") + prefix + children)
    return value


def epoch_record(epoch, payer, key_ref):
    encoded = bytearray()
    while epoch >= 128:
        encoded.append((epoch & 127) | 128)
        epoch >>= 7
    encoded.append(epoch)
    # Account, native asset, active flag, epoch, spend ref, optional recovery.
    return bytes([len(payer)]) + payer + bytes([1, 1]) + encoded + key_ref + b"\x01" + bytes([0x99])*32


def review(binary, fixture):
    vector = fixture.read_bytes()
    if sha(vector).hex() != FIXTURE_HASH:
        raise ValueError("input must be the pinned, published AOEM qualification vector")
    pk = vector[:1952]
    signatures = [vector[1952:5261], vector[5261:8570]]
    intent = vector[8570:8687]
    statement = vector[8687:9055]
    payment = vector[9055:9087]
    digest = sha(b"NOVOVM/asset/private-payment-public-inputs/v1\0" + statement[:144]
                 + b"\x01" + statement[144:176] + b"\x03" + statement[176:])
    if digest != payment:
        raise ValueError("canonical payment digest mismatch")
    domain = statement[:40]
    payer = intent[1:33]
    recipient = intent[41:61]
    key_ref = sha(b"novovm-uca-spend-key/mldsa65/v1\0" + pk)
    note = vector[9087:9231]
    path = vector[9231:]
    if len(path) != 204:
        raise ValueError("unexpected public fixture path lengths")
    def owner_ref(account_id):
        return sha(b"NOVOVM/private-note-owner/v1\0" + bytes([len(account_id)]) + account_id)

    def note_at_parent(opening):
        commitment = sha(b"NOVOVM/private-note/v2\0" + domain + opening)
        storage_key = b"NOVOVM/asset/private-note-state/v1\0" + domain + commitment
        return page_root(storage_key, opening[80:112], path[:68]) == statement[80:112]

    # Public recovery input from payment_fixture/controller_challenge in AOEM.
    key = sha(b"NOVOVM/private-nullifier-seed/v1\0" + domain + bytes([len(payer)]) + payer
              + bytes([0x93]) * 32)
    note_commitment = sha(b"NOVOVM/private-note/v2\0" + domain + note)
    nullifier = sha(b"NOVOVM/private-note-nullifier/v1\0" + domain + note_commitment + key)
    note_checks = {
        "signed_payer_owns_input": note[:32] == owner_ref(payer),
        "input_at_controller_parent": note_at_parent(note),
        "key_matches_input_commitment": sha(b"NOVOVM/private-nullifier-key/v1\0" + key) == note[112:144],
        "derived_identifier_matches_signed_input": nullifier == statement[144:176],
        "substituted_owner_at_same_parent": note_at_parent(owner_ref(recipient) + note[32:]),
    }
    if not all(note_checks[name] for name in (
        "signed_payer_owns_input", "input_at_controller_parent", "key_matches_input_commitment",
        "derived_identifier_matches_signed_input",
    )) or note_checks["substituted_owner_at_same_parent"]:
        raise ValueError("unexpected payment input binding results")
    account = b"novovm/asset-spend-state/v2/" + domain + b"/account/\x20" + payer
    epoch = int.from_bytes(intent[33:41], "big")
    messages = []
    roots = []
    for generation in (epoch, epoch + 1):
        messages.append(b"NUAS\x03\x41\x01" + intent[:1] + domain + b"\x20" + payer
                        + generation.to_bytes(8, "big") + key_ref + b"\x14" + recipient
                        + b"\x01" + intent[61:] + b"\x00" + payment)
        record = epoch_record(generation, payer, key_ref)
        length_ok = page_root(account + b"/len", len(record).to_bytes(4, "little"),
                              path[68:136]) == statement[80:112]
        data_ok = page_root(account + b"/page/\x00\x00", record, path[136:]) == statement[80:112]
        roots.append(length_ok and data_ok)

    version = subprocess.check_output([binary, "version"], text=True).strip()
    outcomes = {}
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        # SubjectPublicKeyInfo for id-ml-dsa-65, followed by the raw 1952-byte key.
        keyfile = tmp/"public.der"
        keyfile.write_bytes(bytes.fromhex("308207b2300b0609608648016503040312038207a100") + pk)

        def check(label, data, sig, expect, option):
            (tmp/"input").write_bytes(data)
            (tmp/"signature").write_bytes(sig)
            proc = subprocess.run([binary, "pkeyutl", "-verify", "-rawin", "-pubin",
                                   "-keyform", "DER", "-inkey", str(keyfile), "-in", str(tmp/"input"),
                                   "-sigfile", str(tmp/"signature"), "-pkeyopt", option],
                                  capture_output=True)
            if proc.returncode != (0 if expect else 1) or (
                not expect and b"Signature Verification Failure" not in proc.stdout + proc.stderr
            ):
                raise RuntimeError(f"unexpected verifier result for {label}: {proc.stderr.decode(errors='replace')}")
            outcomes[label] = expect

        pure = "context-string:" + CONTEXT.decode()
        reps = [shake(shake(pk) + bytes([0, len(CONTEXT)]) + CONTEXT + m) for m in messages]
        for i, label in enumerate(("parent_epoch", "other_epoch")):
            check(label + "_original", messages[i], signatures[i], True, pure)
            check(label + "_external_mu", reps[i], signatures[i], True, "mu:1")
        check("substituted_message", messages[1], signatures[0], False, pure)
        check("substituted_mu", reps[1], signatures[0], False, "mu:1")
        check("payment_digest_alone", payment, signatures[0], False, pure)
    if roots != [True, False]:
        raise ValueError("unexpected controller membership results")
    return {"scope": "Published isolated controller vector, no payment broadcast or full proving benchmark",
            "fixture_sha256": FIXTURE_HASH, "verifier": version, "signature_verification": outcomes,
            "controller_at_same_parent": {"parent_epoch": roots[0], "other_epoch": roots[1]},
            "input_note_at_same_parent": note_checks,
            "same_public_payment_digest": True, "same_spend_public_key": True,
            "raw_message_bytes": len(messages[0]), "representative_bytes": len(reps[0])}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--openssl", default="openssl")
    args = parser.parse_args()
    print(json.dumps(review(args.openssl, args.fixture), indent=2))
