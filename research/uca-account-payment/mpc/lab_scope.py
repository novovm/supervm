"""Inventory checks embedded in the lab-only executable. No sockets or signing."""
import os
import stat
import subprocess
import sys

if __name__ != "_lab_embedded":
    from hashlib import sha256
    from pathlib import Path
    import time
    from preflight_rep4_inventory import parse, require, review, SUITES


def protected(path, limit, *, admin=False):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as file:
        meta = os.fstat(fd)
        require(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1)
        require(meta.st_uid == (0 if admin else os.geteuid()))
        require(stat.S_IMODE(meta.st_mode) == (0o444 if admin else 0o600))
        raw = file.read(limit + 1)
        require(len(raw) <= limit)
        return raw


def authority(pin, party):
    folder = Path("/etc/nov-rep4-lab")
    require(os.geteuid() != 0 and folder.resolve(strict=True) == folder)
    meta = folder.lstat()
    require(meta.st_uid == 0 and not meta.st_mode & 0o022)
    raw = protected(folder / "approval", 256, admin=True)
    parts = raw.decode("ascii").split()
    require(len(parts) == 3 and parts[:2] == [pin, str(party)])
    return parts[2]


def match(plan, party, domain, common, seat, mirror, trust):
    require(type(party) is int and 0 <= party < 4)
    require(plan["common"] == common)
    require(plan["seats"][party] == seat and seat["domain"] == domain)
    require(plan["seats"][(party + 1) % 4]["payment_pin"] == mirror)
    require([s["tls_cert"] for s in plan["seats"]] == trust)


def fingerprint(path, limit):
    return sha256(protected(path, limit)).hexdigest()


def spki(cert):
    def pub(args, data):
        return subprocess.run(["/usr/bin/openssl", *args], input=data, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, timeout=5, check=True, env={}).stdout
    public = pub(["x509", "-noout", "-pubkey"], cert)
    return sha256(pub(["pkey", "-pubin", "-outform", "DER"], public)).hexdigest()


def run():
    _, path, sid, pin, index, frame, depth, context, program, launcher = sys.argv
    party = int(index)
    domain = authority(pin, party)
    node = Path(path)
    require(node.name == f"rep4-party-{party}" and node.resolve(strict=True) == node)
    require(len(sid) == 64 and bytes.fromhex(sid).hex() == sid)
    policy = node / "lab"
    session = node / "sessions" / sid
    reviewed = node / "reviewed" / sid
    for folder in (policy, node / "reviewed", node / "Player-Data", session):
        meta = folder.lstat()
        require(stat.S_ISDIR(meta.st_mode) and meta.st_uid == os.geteuid())
        require(stat.S_IMODE(meta.st_mode) == 0o700)
    plan_raw = protected(policy / "plan.json", 16384)
    reports = [protected(policy / f"report-{i}.json", 16384) for i in range(4)]
    peers = protected(node / "peers.txt", 1024)
    review(plan_raw, pin, peers, reports, int(time.time()), compiled_program=program)
    plan = parse(plan_raw)
    # The timeout budget must fit entirely inside the approved window.
    require(time.time() + 13 < plan["until_utc"])
    require((int(depth), context) == SUITES[frame])
    shared = dict(mode="U32Q-unsigned-only", frame=frame, depth=int(depth), context=context,
                  program=program, launcher=launcher, peers=sha256(peers).hexdigest(),
                  session=sha256(bytes.fromhex(sid)).hexdigest(),
                  statement=fingerprint(session / "statement.bin", 340),
                  binding=fingerprint(reviewed.with_suffix(".binding"), 384))
    for name, filename, size in (("rules", "uca32-parent-rules.bin", 72), ("parent", "parent.bin", 64),
                                 ("chain", "chain.bin", 52), ("roster", "roster.bin", 7808)):
        shared[name] = fingerprint(node / filename, size)
    certs = [protected(node / "Player-Data" / f"P{i}.pem", 8192) for i in range(4)]
    trust = [sha256(c).hexdigest() for c in certs]
    local = protected(reviewed, 404)
    require(len(local) == 404)
    mirror = protected(reviewed.with_suffix(".mirror"), 32).hex()
    seat = dict(domain=domain, tls_cert=trust[party], tls_spki=spki(certs[party]),
                state_pin=local[340:372].hex(), payment_pin=local[372:].hex(),
                approval_file=fingerprint(reviewed.with_suffix(".approval"), 120 * 22))
    match(plan, party, domain, shared, seat, mirror, trust)
    require(time.time() + 13 < plan["until_utc"])
    print(seat["approval_file"])


if __name__ == "_lab_embedded":
    run()
