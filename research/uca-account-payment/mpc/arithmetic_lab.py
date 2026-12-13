"""Fixed laboratory arithmetic only. No transaction or admission protocol."""
import argparse
import hashlib
import fcntl
import ipaddress
import json
import os
from pathlib import Path
import stat
import subprocess
import tempfile
import time

PINS = (
    "d17ac16aafc2990479009d077d9e4a86578f21296c3c2062237d01be5cff106d",
    "09fcd5949e9f59222c74cb8c09313aa368d1b6b43b844f7ffefb748c857b31a6",
    "9e730f63f62c791d86f769e04cc3539208dab85facdc5d596412fc4a23b2e9c8",
    "30756db3a5e69e8f716900057c0c05f5e47ec7a8d3787cf1e7a06834bcf6e6be",
)
ARTIFACTS = "b9d92acb12f30f6315a2512c8119c49651f91fa32ddef16b9817b394fd70c6eb"
CASES = ("valid", "excess", "mirror", "shift", "digest", "absent")
PORTS = (49080, 49081, 15402, 49083)
PRIVATE = tuple(map(ipaddress.IPv4Network, ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")))


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def private(path, directory=False):
    meta = path.lstat()
    kind = stat.S_ISDIR if directory else stat.S_ISREG
    require(kind(meta.st_mode) and meta.st_uid == os.geteuid() and (directory or meta.st_nlink == 1)
            and stat.S_IMODE(meta.st_mode) == (0o700 if directory else 0o600),
            "private directory (0700) or file (0600) ownership mismatch")


def peers(data, pin):
    require(digest(data) == pin, "wrong peer digest")
    # The former C2 distribution included an app workstation. Even a matching
    # old operator-supplied digest must not reactivate this retired roster.
    require(pin != "6e669c587ca8ce43acfd60c01ce62febca911c2bf27a7ad8119d48b75de66dcd",
            "retired C2 peer roster")
    lines = data.decode("ascii").split("\n")
    require(len(lines) == 5 and lines[-1] == "", "expected four LF-terminated peers")
    hosts = set()
    for line, port in zip(lines, PORTS):
        address = ipaddress.IPv4Address(line.partition(":")[0])
        require(any(address in subnet for subnet in PRIVATE) and line == f"{address}:{port}",
                "wrong lab host or port")
        hosts.add(address)
    require(len(hosts) == 4, "four distinct lab addresses required")


def vector(data, party, case):
    require(digest(data) == PINS[party], "wrong seat or unpinned vector")
    obj = json.loads(data)
    require(obj["party"] == party, "wrong party")
    text = obj["cases"][case]
    require(len(text.split()) == 448, "unexpected vector size")
    return text


def package(common):
    manifest = (common / "hidden_query_joint.sha256").read_bytes().replace(b"\r\n", b"\n")
    require(digest(manifest) == ARTIFACTS, "unpinned program manifest")
    for row in manifest.decode().splitlines():
        pin, name = row.split()
        path = common / name
        require(path.resolve(strict=True) == path and digest(path.read_bytes()) == pin,
                "wrong player or bytecode")
    exe = common / "bin/Linux-adx/rep4-ring-party.x"
    require(os.access(exe, os.X_OK), "missing player execute permission")
    return exe


def openssl(args):
    result = subprocess.run(["/usr/bin/openssl", *args], capture_output=True, check=True,
                            stdin=subprocess.DEVNULL, timeout=6)
    return result.stdout


def transport(tls, party, pin, seconds):
    private(tls, True)
    names = [f"P{i}.pem" for i in range(4)]
    key = tls / f"P{party}.key"
    private(key)
    require(set(p.name for p in tls.iterdir()) == {*names, key.name},
            "tls must contain only the four public certificates and one local key")
    certs = [tls / name for name in names]
    require(all(stat.S_ISREG(p.lstat().st_mode) for p in certs)
            and digest(b"".join(p.read_bytes() for p in certs)) == pin, "certificate digest mismatch")
    pubs = []
    for i, path in enumerate(certs):
        identity = openssl(["x509", "-in", path, "-noout", "-subject", "-nameopt", "RFC2253"])
        require(identity == f"subject=CN=P{i}\n".encode(), "wrong party certificate")
        openssl(["x509", "-in", path, "-noout", "-checkend", str(seconds)])
        pubs.append(openssl(["x509", "-in", path, "-noout", "-pubkey"]))
    require(len(set(pubs)) == 4 and pubs[party] == openssl(["pkey", "-in", key, "-passin", "pass:",
                                                           "-pubout"]), "TLS key mismatch")
    return certs, key


def execute(args):
    root = Path.cwd()
    common = root / "common"
    seat = root / f"seat-{args.party}"
    private(root, True)
    private(seat, True)
    private(seat / "vector.json")
    private(root / "peers.txt")
    require(not any((root/f"seat-{i}").exists() for i in range(4) if i != args.party),
            "only the assigned seat is allowed")
    require(not any((root/name).exists() for name in ("receipt.seed", "sessions", "reviewed", "reservations")),
            "dedicated arithmetic directory required")
    peer_data = (root/"peers.txt").read_bytes()
    peers(peer_data, args.peers_sha256)
    text = vector((seat/"vector.json").read_bytes(), args.party, args.case)
    exe = package(common)
    delay = 0 if args.start is None else args.start - time.time()
    require(0 <= delay <= 3600, "start must be within next hour")
    certs, key = transport(root/"tls", args.party, args.tls_sha256, int(delay)+args.timeout+30)
    print(f"ARITH_ONLY ready P{args.party} case={args.case} start={args.start} no_admission=true", flush=True)
    if args.start is None:
        return
    with tempfile.TemporaryDirectory(prefix="isolated-arithmetic-", dir=root) as tmp:
        folder = Path(tmp)
        d = folder/"Player-Data"
        d.mkdir(mode=0o700)
        for path in certs:
            (d/path.name).write_bytes(path.read_bytes())
        require(digest(b"".join((d/p.name).read_bytes() for p in certs)) == args.tls_sha256,
                "certificates changed")
        (d/key.name).symlink_to(key)
        openssl(["rehash", d])
        (folder/"Programs").symlink_to(common/"Programs", target_is_directory=True)
        (folder/"peers.txt").write_bytes(peer_data)
        (d/f"Input-P{args.party}-0").write_text(text+"\n", encoding="ascii")
        while (remaining := args.start - time.time()) > 0:
            time.sleep(min(0.2, remaining))
        package(common)
        require(abs(time.time() - args.start) <= 5, "missed lab window")
        start = time.monotonic()
        if args.case == "absent" and args.party == 3:
            print("ARITH_ONLY P3 deliberately absent admission=false", flush=True)
            return
        try:
            result = subprocess.run([exe, str(args.party), "hidden_query_joint", "-ip", "peers.txt",
                                 "-m", "empty", "-OF", "."], cwd=folder, stdin=subprocess.DEVNULL,
                                env={}, capture_output=True, timeout=args.timeout, check=False)
        except subprocess.TimeoutExpired as exc:
            require(b"joint " not in (exc.stdout or b""), "partial result on timeout")
            if args.case != "absent":
                raise
            print(f"ARITH_ONLY P{args.party} absent timeout no_result admission=false", flush=True)
            return
        if args.case == "absent":
            require(result.returncode != 0 and b"joint " not in result.stdout, "unexpected quorum")
            print(f"ARITH_ONLY P{args.party} absent aborted rc={result.returncode} admission=false", flush=True)
            return
        if result.returncode:
            print(f"player failed rc={result.returncode} stderr_digest={digest(result.stderr)}", flush=True)
            (root / f"local-stderr-{args.start}").write_bytes(result.stderr)
            raise ValueError("player failed")
        elapsed = time.monotonic() - start
        lines = [line.split() for line in result.stdout.decode().splitlines() if line.startswith("joint ")]
        expected = int(args.case == "valid")
        public = text.split()[:16]
        if args.case == "digest" and args.party == 2:
            public[0] = str(int(public[0]) ^ 1)
        require(lines == [["joint", str(expected)] + public], "unexpected arithmetic output")
        print(f"RESULT {args.case} {digest(result.stdout.split(b'joint ')[-1].splitlines()[0])}", flush=True)
        for line in result.stderr.splitlines():
            if line.startswith(b"Data sent = ") and len(line) < 150:
                print(line.decode("ascii"),flush=True)
        print(f"ARITH_ONLY P{args.party} case={args.case} bit={expected} elapsed_s={elapsed:.3f} "
              "signatures=0 admission=false")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--party", type=int, choices=range(4), required=True)
    parser.add_argument("--case", choices=(*CASES, "all"), required=True)
    parser.add_argument("--interval", type=int, default=60, help="seconds between fixed start times")
    parser.add_argument("--peers-sha256", required=True)
    parser.add_argument("--tls-sha256", required=True)
    parser.add_argument("--start", type=int, help="approved Unix seconds UTC; omit for preflight only")
    os.umask(0o077)
    try:
        args = parser.parse_args()
        require(args.interval >= 30, "allow at least 30 seconds per round")
        lock = os.open(".", os.O_DIRECTORY | os.O_RDONLY)
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        cases = CASES if args.case == "all" else (args.case,)
        start = args.start
        args.timeout = min(120, args.interval - 10) if len(cases) > 1 else 120
        for idx, case in enumerate(cases):
            args.case = case
            args.start = None if start is None else start + idx * args.interval
            execute(args)
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        parser.error(str(error))
