"""Offline preflight for a separately approved four-host lab peer file. No network."""
import argparse
from hashlib import sha256
from ipaddress import IPv4Address, IPv4Network
from pathlib import Path

PRIVATE = tuple(map(IPv4Network, ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")))


def check(data, approved_digest, lab):
    if len(data) > 1024 or sha256(data).hexdigest() != approved_digest:
        raise ValueError("peer file differs from external pin")
    subnet = IPv4Network(lab)
    if not any(subnet.subnet_of(net) for net in PRIVATE):
        raise ValueError("not a dedicated private IPv4 range")
    rows = data.decode("ascii").split("\n")
    if len(rows) != 5 or rows[-1]:
        raise ValueError("need four ordered LF-terminated entries")
    addresses = set()
    for row in rows[:-1]:
        host, _, port = row.partition(":")
        address = IPv4Address(host)
        if (address not in subnet or address in (subnet.network_address, subnet.broadcast_address)
                or address in addresses or not port.isdecimal() or str(int(port)) != port
                or not 1 <= int(port) <= 65535):
            raise ValueError("invalid or repeated host, port or subnet boundary")
        addresses.add(address)


def self_test():
    lab = "192.168.240.0/28"
    # Parser vectors only. Never write endpoints to disk or pass them to a player.
    rows = [f"192.168.240.{i}:20000\n".encode() for i in range(1, 5)]
    valid = b"".join(rows)
    pin = sha256(valid).hexdigest()
    check(valid, pin, lab)
    rejects = [b"".join(reversed(rows)), b"".join(rows[:3]), valid + rows[0],
               valid.replace(b".1:", b".2:").replace(b".2:20000", b".2:20001", 1),
               valid.replace(b".1:", b".15:"), valid.replace(b".1:", b".16:"),
               valid.replace(b"20000", b"65536"), valid.replace(b"\n", b"\r\n"),
               valid.replace(b"192.168.240", b"127.0.0"), valid.replace(b"192.168.240", b"8.8.8")]
    for i, data in enumerate(rejects):
        try:
            check(data, pin if i == 0 else sha256(data).hexdigest(), "8.8.8.0/28" if i == 9 else lab)
        except ValueError:
            continue
        raise AssertionError(f"accepted invalid case {i}")
    print(f"offline parser only: 1 valid, {len(rejects)} rejected")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--peers", type=Path)
    parser.add_argument("--approved-sha256")
    parser.add_argument("--lab-subnet")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    else:
        if not all((args.peers, args.approved_sha256, args.lab_subnet)):
            parser.error("missing peer file, external pin or lab subnet")
        try:
            with args.peers.open("rb") as file:
                check(file.read(1025), args.approved_sha256, args.lab_subnet)
        except (OSError, ValueError):
            parser.error("peer file failed offline preflight")
        print("Peer file format and pin match only. No host independence or authorization inferred.")
