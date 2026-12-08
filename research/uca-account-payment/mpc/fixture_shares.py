"""Provision public test vectors as four additive shares. The lab dealer sees its fixtures."""

import argparse
from pathlib import Path
from secrets import randbits

NOV = 1_000_000_000
PARTIES = 4
RING = 1 << 64
MASK = (1 << 32) - 1


def words(amount):
    return [(amount >> (32 * i)) & MASK for i in range(4)]


def spend(old, send, change, fee=NOV):
    return words(old) + words(send) + words(change) + words(fee)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("player_directory", type=Path)
    args = parser.parse_args()
    directory = args.player_directory
    directory.mkdir(exist_ok=True)

    bad_limbs = spend(100 * NOV, 60 * NOV, 39 * NOV)
    bad_limbs[0] += 1 << 32
    values = (
        words(100 * NOV)
        + spend(100 * NOV, 60 * NOV, 39 * NOV)
        + spend(39 * NOV, 20 * NOV, 18 * NOV)
        + spend(1000 * NOV, 960 * NOV, 39 * NOV)
        + spend(100 * NOV, 101 * NOV, 0)
        + spend(39 * NOV, 20 * NOV, 19 * NOV)
        + bad_limbs
        + words(0)
        + spend(0, (1 << 128) - NOV, 0)
    )

    players = [[] for _ in range(PARTIES)]
    for value in values:
        shares = [randbits(64) for _ in range(PARTIES - 1)]
        shares.append((value - sum(shares)) % RING)
        for player, share in zip(players, shares):
            player.append(str(share if share < RING // 2 else share - RING))
    for index, shares in enumerate(players):
        with (directory / f"Input-P{index}-0").open("x", encoding="ascii") as output:
            output.write(" ".join(shares))
            output.write("\n")


if __name__ == "__main__":
    main()
