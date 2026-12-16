"""One-shot H3 qualification. No admission, signatures or ledger access."""
import os
from pathlib import Path
import ipaddress
import subprocess
import sys
import tempfile
import time

from arithmetic_lab import PORTS, PRIVATE, digest, private, require, transport

MANIFEST = "f927ff21be90f135ae760750fde4e444040344a57e88c8be6c4bf724d03edba1"


def header(line):
    words = [int(i) for i in line.split()]
    require(len(words) == 458 and all(-(2**63) <= i < 2**63 for i in words)
            and all(0 <= i < 2**32 for i in words[:16]), "bad H3 input")
    return b"".join(i.to_bytes(4, "big") for i in words[:16])


def seal(lines, pin):
    """Coordinator seals each fresh, qualification-only row once, never a production input."""
    root = Path.home() / "nov-h3-seats"
    private(root, True)
    private(root / "public", True)
    require(os.getuid() != 0 and len(lines) == 4 and len(set(map(header, lines))) == 1,
            "inconsistent H3 session")
    certs = [(root / "public" / f"P{i}.pem").read_bytes() for i in range(4)]
    require(digest(b"".join(certs)) == pin and len(set(certs)) == 4, "wrong roster")
    out = root / "sealed"
    out.mkdir(mode=0o700)
    for i, line in enumerate(lines):
        cert = root / "public" / f"P{i}.pem"
        body = subprocess.run(["openssl", "cms", "-encrypt", "-binary", "-aes-256-gcm",
                               "-outform", "DER", str(cert)], input=line.encode("ascii"),
                              stdout=subprocess.PIPE, check=True).stdout
        (out / f"P{i}.cms").write_bytes(body)
    (out / "session").write_text(header(lines[0]).hex() + "\n")


def material(folder):
    base = Path(__file__).resolve().parent
    manifest = (base / "h3_fee.sha256").read_bytes()
    require(digest(manifest) == MANIFEST, "wrong manifest")
    for line in manifest.decode().splitlines():
        pin, name = line.split()
        data = (base / name).read_bytes()
        require(digest(data) == pin, "unapproved artifact")
        dst = folder / name
        dst.parent.mkdir(exist_ok=True, parents=True)
        dst.write_bytes(data)
    exe = folder / "bin/Linux-adx/rep4-ring-party.x"
    exe.chmod(0o700)
    return exe


def play(party, tls_pin, peer_pin, start, sealed_pin=None, session=None):
    os.umask(0o077)
    root = Path.cwd()
    private(root, True)
    require(os.getuid() != 0 and party in range(4), "seat")
    delay = start - time.time()
    require(start == 0 or 0 < delay <= 900, "window")
    certs, key = transport(root / "tls", party, tls_pin, max(0, int(delay))+150)
    peers = Path(__file__).with_name("peers.txt").read_bytes()
    require(digest(peers) == peer_pin, "wrong peer list")
    hosts = []
    for addr, port in zip(peers.decode().splitlines(), PORTS, strict=True):
        host = ipaddress.IPv4Address(addr.partition(":")[0])
        require(addr == f"{host}:{port}" and any(host in net for net in PRIVATE), "address")
        hosts.append(host)
    # Only P3 can share P1's relay host. Each seat has a different pinned key.
    require(len(set(hosts[:3])) == 3 and hosts[3] not in (hosts[0], hosts[2]), "relay")
    with tempfile.TemporaryDirectory(dir="/dev/shm") as ram, tempfile.TemporaryDirectory(dir=root) as tmp:
        work = Path(tmp)
        exe = material(work)
        if not start:
            print("preflight OK", party)
            return
        sealed = Path(f"P{party}.cms").read_bytes()
        require(digest(sealed) == sealed_pin, "wrong sealed input")
        line = subprocess.run(["openssl", "cms", "-decrypt", "-binary", "-inform", "DER",
                               "-inkey", str(key), "-recip", str(certs[party])],
                              input=sealed, stdout=subprocess.PIPE, check=True).stdout
        require(header(line).hex() == session, "wrong session")
        with (root / ("used-" + session)).open("x"):
            pass
        data = Path(ram)
        (work / "Player-Data").symlink_to(data)
        for cert in certs:
            (data / cert.name).write_bytes(cert.read_bytes())
        require(digest(b"".join((data/c.name).read_bytes() for c in certs)) == tls_pin, "roster changed")
        (data / key.name).symlink_to(key)
        subprocess.run(["openssl", "rehash", str(data)], check=True)
        (data / f"Input-P{party}-0").write_bytes(line + b"\n")
        (work / "peers.txt").write_bytes(peers)
        time.sleep(max(0, start - time.time()))
        require(abs(time.time() - start) <= 5, "missed window")
        begin = time.monotonic()
        result = subprocess.run([exe, str(party), "h3_fee", "-ip", "peers.txt", "-m", "empty", "-OF", "."],
                                cwd=work, stdin=subprocess.DEVNULL, env={}, capture_output=True, timeout=120)
        expected = ["joint", "1", *line.decode().split()[:16]]
        replies = [s.split() for s in result.stdout.decode().splitlines() if s.startswith("joint ")]
        require(result.returncode == 0 and replies == [expected], "no matching valid result")
        print(f"P{party} H3 bit=1 session={session} wall={time.monotonic()-begin:.3f}s admission=false")
        for item in result.stderr.splitlines():
            if item.startswith((b"Time = ", b"Data sent = ", b"Global data sent = ")) and len(item) < 150:
                print(item.decode("ascii"))


if __name__ == "__main__":
    play(int(sys.argv[1]), sys.argv[2], sys.argv[3], int(sys.argv[4]), *sys.argv[5:])
