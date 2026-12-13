"""Read-only comparison of an offline UCA32 packet and optional U32Q records.

No key, witness, share or network input. Never generate a statement, pin,
reservation, receipt or authorization. A match is not authenticated funding.
Use only local protected files from the named isolated qualification run.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from time import perf_counter_ns
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

# C's independently built verify-six-vector.exe, not the certified-chain reader.
VERIFIER = "c1ae3e7e386971de20fc57be836071f223bce9f909549eb1e3024f53f5bd3a1a"
AOEM = "cfbe718b4993f864612bff75318bd59cbd1511df6948cda955933663154597d1"
PARAMS = "76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876"


def require(ok, what):
    if not ok:
        raise ValueError(what)


def exact(path, size):
    require(path.is_file() and not path.is_symlink(), "missing or indirect input")
    with path.open("rb") as src:
        data = src.read(size + 1)
    require(len(data) == size, "unexpected input size")
    return data


def check_files(args):
    for path, digest in ((args.verifier, VERIFIER), (args.aoem, AOEM), (args.params, PARAMS)):
        require(path.is_absolute() and path.is_file() and not path.is_symlink(), "invalid tool path")
        with path.open("rb") as src:
            require(hashlib.file_digest(src, "sha256").hexdigest() == digest, "tool or params pin mismatch")


def check_wire(packet, header):
    """Independently bind the public U32Q projection, never a proof verdict."""
    require(len(packet) == 34708 and len(header) == 547, "wrong vector size")
    require(header[:8] == b"AONK1306" and packet[:8] == b"NVNPAY01", "suite mismatch")
    require(packet[152] == 1 and packet[185] == 3, "wrong count")
    outputs = []
    pos = 186
    for _ in range(3):
        require(packet[pos+64:pos+74] == b"\x00\x89NVNREC01", "wrong recovery profile")
        body = packet[pos+66:pos+203]
        digest = hashlib.sha256(b"NOVOVM/private-recovery/v1\0" + body).digest()
        require(digest == packet[pos+32:pos+64], "recovery body mismatch")
        outputs.append(packet[pos:pos+64])
        pos += 203
    require(int.from_bytes(packet[pos:pos+4], "big") == len(packet) - pos - 4
            and packet[pos+4:pos+12] == b"NVK13A02", "wrong proof envelope")
    key = packet[pos+12:pos+12+1952]
    key_ref = hashlib.sha256(b"novovm-uca-spend-key/mldsa65/v1\0" + key).digest()
    require(key_ref == header[80:112], "one-time key mismatch")
    ordered = b"".join(outputs)
    require(packet[8:152] + packet[153:185] + ordered == header[112:480],
            "packet differs from review header")
    digest = hashlib.sha256(b"NOVOVM/asset/private-payment-public-inputs/v1\0"
                            + packet[8:186] + ordered).digest()
    require(digest == header[16:48], "payment digest mismatch")


def verify_packet(args, packet):
    run = subprocess.run([args.verifier, args.mode, args.aoem, args.params, args.directory],
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90)
    require(run.returncode == 0, "independent verifier refused offline vector")
    report = re.fullmatch(
        rb"offline_only=true authenticated_ledger=false asset_admission=false outputs=3 "
        rb"proof_bytes=28640 packet_bytes=34708 verify_ms=(\d+\.\d+) "
        rb"decode_signature_verify_ms=(\d+\.\d+) rejected=8 sha256=([a-f0-9]{64})",
        run.stdout.strip())
    require(report and report[3].decode() == hashlib.sha256(packet).hexdigest(),
            "unexpected verifier report or changed packet")
    return float(report[1]), float(report[2])


def review_inputs(args):
    return tuple(exact(getattr(args, name), size) for name, size in (
        ("statement", 340), ("rules", 72), ("binding", 384), ("pin", 404),
        ("mirror", 32), ("chain", 52), ("parent", 64)))


def review_packet(args, provided):
    check_files(args)
    header_path = args.directory / "header.bin"
    packet_path = args.directory / "offline-only.nvnpay"
    header = exact(header_path, 547)
    packet = exact(packet_path, 34708)
    inputs = review_inputs(args) if provided else None
    start = perf_counter_ns()
    # Only the independent Rust verifier is launched. Local byte checks read
    # an immutable snapshot and never consume its verdict or release any pin.
    with ThreadPoolExecutor() as executor:
        verification = executor.submit(verify_packet, args, packet)
        check_start = perf_counter_ns()
        check_wire(packet, header)
        if inputs:
            statement, rules, binding, pin, mirror, chain, parent = inputs
            compare(packet, header, statement, rules, binding, pin, args.party,
                    bytes.fromhex(args.session), mirror, chain, parent)
        fields_ms = (perf_counter_ns() - check_start) / 1e6
        proof_ms, total_ms = verification.result()
    require(exact(header_path, 547) == header and exact(packet_path, 34708) == packet,
            "vector changed during check")
    if inputs:
        require(review_inputs(args) == inputs, "local review materials changed")
    return proof_ms, total_ms, fields_ms, (perf_counter_ns() - start) / 1e6


def compare(packet, header, statement, rules, binding, pin, party, session, mirror, chain, parent):
    # Mirrors the U32Q check_packet and check_transition public fields only.
    # Parent rules, pin, session and reviewed binding must arrive independently.
    require((len(statement), len(rules), len(binding), len(pin), len(session)) ==
            (340, 72, 384, 404, 32) and party in range(4), "invalid review dimensions")
    require(statement[44:52] != bytes(8), "zero U32Q epoch")
    commitments = [binding[i:i+32] for i in range(128, 384, 32)]
    require(bytes(32) not in commitments and len(set(commitments)) == 8,
            "missing or aliased seat commitments")
    public = header[112:480]
    require(pin[:340] == statement and statement[40:44] == b"U32Q", "reviewed statement mismatch")
    require(statement[:52] == chain and statement[52:116] == parent, "local configuration mismatch")
    require(statement[116:148] == session != bytes(32), "wrong session")
    require(statement[:40] == public[:40] and statement[52:116] == public[48:112],
            "wrong chain or parent")
    require(rules[:8] == public[40:48] and rules[8:40] == public[112:144]
            and rules[40:] == header[48:80] != bytes(32), "wrong parent policy")
    require(binding[:32] == hashlib.sha256(packet).digest() and binding[32:128] == header[16:112],
            "packet or signed message mismatch")
    require(statement[212:244] == public[144:176], "wrong nullifier")
    for i in range(3):
        require(statement[244+32*i:276+32*i] == public[176+64*i:208+64*i], "wrong output order")
    offset = party * 32
    require(pin[340:372] == binding[128+offset:160+offset]
            and pin[372:] == binding[256+offset:288+offset], "party hash mismatch")
    neighbor = 256 + 32 * ((party + 1) % 4)
    require(mirror == binding[neighbor:neighbor+32], "neighbor mirror mismatch")
    require(statement[148:212] == hashlib.sha512(
        b"NOV/uca32/rep4/effect/v1\0" + statement[:148] + binding).digest(), "effect mismatch")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["read", "read-respend"])
    for key in ("verifier", "aoem", "params", "directory"):
        parser.add_argument(key, type=Path)
    for key in ("statement", "rules", "binding", "pin", "mirror", "chain", "parent"):
        parser.add_argument("--" + key, type=Path)
    parser.add_argument("--party", type=int, choices=range(4))
    parser.add_argument("--session", help="independently supplied session ID in hex")
    args = parser.parse_args()
    optional = [args.statement, args.rules, args.binding, args.pin, args.party, args.session,
                args.mirror, args.chain, args.parent]
    provided = sum(v is not None for v in optional)
    require(provided in (0, len(optional)), "all review fields required together")
    if provided:
        require(re.fullmatch("[0-9a-f]{64}", args.session), "invalid session encoding")
    proof_ms, total_ms, fields_ms, wall_ms = review_packet(args, provided)
    print(json.dumps(dict(offline_only=True, signature_and_proof_verified=True, rejected=8,
                          proof_ms=proof_ms, decode_signature_proof_ms=total_ms,
                          local_field_checks_ms=fields_ms, joint_diagnostic_wall_ms=wall_ms,
                          reviewed_fields="matched" if provided else "not_supplied",
                          authenticated_parent=False, controller_verified=False,
                          shares_verified=False, mpc_executed=False, asset_admission=False)))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        # Never echo arguments, paths, blobs or raw child diagnostics.
        print(str(exc) if isinstance(exc, ValueError) else "local qualification failed", file=sys.stderr)
        sys.exit(1)
