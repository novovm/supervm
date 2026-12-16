"""One-shot H3 qualification. No admission, signatures or ledger access."""
import os
import re
import fcntl
from pathlib import Path
import ipaddress
import subprocess
import sys
import tempfile
import time

from arithmetic_lab import PORTS, PRIVATE, digest, private, require, transport

MANIFEST = "f927ff21be90f135ae760750fde4e444040344a57e88c8be6c4bf724d03edba1"


# Export only numeric phase counters, never an arbitrary diagnostic tail.
_NUMBER = rb"([0-9]+(?:[.][0-9]+)?(?:[eE][+-]?[0-9]+)?)"
_PHASE = (_NUMBER + rb" seconds \(" + _NUMBER + rb" MB, ([0-9]+) rounds, "
          + _NUMBER + rb" CPU seconds, " + _NUMBER + rb" communication seconds\)")
_TIMING = re.compile(rb"Spent " + _PHASE + rb" on the online phase and "
                     + _PHASE + rb" on the preprocessing/offline phase[.]")


def phase_metrics(stderr):
    reports = [m for line in stderr.splitlines() if len(line) <= 512
               if (m := _TIMING.fullmatch(line))]
    if len(reports) != 1:
        return ["phase_metrics=unavailable"]
    fields = reports[0].groups()
    return ["phase={} elapsed_s={} MB={} rounds={} cpu_s={} communication_s={}".format(
        name, *(v.decode("ascii") for v in fields[i:i + 5]))
        for name, i in (("online", 0), ("preprocessing", 5))]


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


def sealed_input(data, party, payload):
    # Per-process backing independent of WSL /dev/shm mount lifetimes.
    stream = os.fdopen(os.memfd_create("h3-seat", os.MFD_ALLOW_SEALING | os.MFD_CLOEXEC), "w+b")
    try:
        stream.write(payload)
        stream.flush()
        stream.seek(0)
        fd = stream.fileno()
        fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW |
                    fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_SEAL)
        link = data / f"Input-P{party}-0"
        link.symlink_to(f"/proc/self/fd/{fd}")
        require(link.read_bytes() == payload, "inaccessible seat input")
        return stream
    except BaseException:
        stream.close()
        raise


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
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        work = Path(tmp)
        exe = material(work)
        data = work / "Player-Data"
        data.mkdir(mode=0o700)
        for cert in certs:
            (data / cert.name).write_bytes(cert.read_bytes())
        require(digest(b"".join((data/c.name).read_bytes() for c in certs)) == tls_pin, "roster changed")
        (data / key.name).symlink_to(key)
        subprocess.run(["openssl", "rehash", str(data)], check=True)
        subprocess.run(["openssl", "verify", "-CApath", "Player-Data",
                        *(str(Path("Player-Data") / cert.name) for cert in certs)],
                       cwd=work, env={}, check=True, stdout=subprocess.DEVNULL)
        import ssl
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.load_cert_chain(data / certs[party].name, data / key.name)
        if not start:
            with sealed_input(data, party, b""):
                pass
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
        (work / "peers.txt").write_bytes(peers)
        while (remaining := start - time.time()) > 0:
            time.sleep(min(0.1, remaining))
        require(abs(time.time() - start) <= 5, "missed window")
        begin = time.monotonic()
        with sealed_input(data, party, line + b"\n") as fd:
            result = subprocess.run([exe, str(party), "h3_fee", "-ip", "peers.txt", "-m", "empty", "-v", "-OF", "."],
                                cwd=work, stdin=subprocess.DEVNULL, env={}, capture_output=True, timeout=120, pass_fds=(fd.fileno(),))
        expected = ["joint", "1", *line.decode().split()[:16]]
        replies = [s.split() for s in result.stdout.decode().splitlines() if s.startswith("joint ")]
        if result.returncode or replies != [expected]:
            hints = [w.decode() for w in (b"socket", b"bind", b"connect", b"stream", b"tls",
                                          b"invalid", b"authentication", b"input", b"permission")
                     if w in result.stderr.lower()]
            # Classify player diagnostics locally. Never export raw stderr or shares.
            known = ("error exception failed resolve unable invalid local remote fatal address server "
                     "client tls ssl refused broken certificate authenticated denied port name peer "
                     "already closed connection stream truncated party timeout failure reset read write "
                     "listen bind missing wrong handshake unexpected end lost sent received system "
                     "opening checksum mac protocol player memory bad host file directory not found").split()
            for msg in result.stderr.lower().splitlines()[-8:]:
                for p in range(4):
                    for suffix in ("key", "pem"):
                        if f"player-data/p{p}.{suffix}".encode() in msg:
                            print("player path", p, suffix, "readable", os.access(data / f"P{p}.{suffix}", os.R_OK))
                print("class:", *(word for word in known if word.encode() in msg))
            print(f"P{party} failed rc={result.returncode} replies={len(replies)} hints={hints}")
            raise ValueError("no matching valid result")
        print(f"P{party} H3 bit=1 session={session} wall={time.monotonic()-begin:.3f}s admission=false")
        for row in phase_metrics(result.stderr):
            print(row)
        for item in result.stderr.splitlines():
            if item.startswith((b"Time = ", b"Data sent = ", b"Global data sent = ")) and len(item) < 150:
                print(item.decode("ascii"))


if __name__ == "__main__":
    play(int(sys.argv[1]), sys.argv[2], sys.argv[3], int(sys.argv[4]), *sys.argv[5:])
