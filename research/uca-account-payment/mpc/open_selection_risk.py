"""Reproducible offline model. No production identities or empirical weights."""
from argparse import ArgumentParser
from bisect import bisect_right
from fractions import Fraction
from functools import cache
from itertools import accumulate
from math import comb, expm1, log1p
from random import Random

SEATS = 4
LIMIT = 1


def binomial_tail(seats, limit, p):
    return sum(comb(seats, k) * p**k * (1-p)**(seats-k)
               for k in range(limit+1, seats+1))


def distinct_outcomes(buckets, without_replacement, seats=SEATS, limit=LIMIT):
    """Each bucket is (is_malicious, per_identity_weight, identity_count)."""
    original = sum(weight * count for _, weight, count in buckets)

    @cache
    def visit(counts, depth, bad):
        if depth == seats:
            return Fraction(1), Fraction(bad > limit)
        remaining = sum(weight * count for (_, weight, _), count in zip(buckets, counts))
        denominator = remaining if without_replacement else original
        accepted = unsafe = Fraction(0)
        for index, ((malicious, weight, _), count) in enumerate(zip(buckets, counts)):
            if count == 0:
                continue
            probability = Fraction(weight * count, denominator)
            next_counts = counts[:index] + (count - 1,) + counts[index+1:]
            a, u = visit(next_counts, depth+1, bad + malicious)
            accepted += probability * a
            unsafe += probability * u
        return accepted, unsafe

    return visit(tuple(count for _, _, count in buckets), 0, 0)


def simulate(buckets, rule, draws, rng):
    without_replacement = rule == "weighted_no_replacement"
    weighted = [(malicious, weight) for malicious, weight, count in buckets for _ in range(count)]
    full = list(accumulate(weight for _, weight in weighted))
    accepted = unsafe = 0
    for _ in range(draws):
        cumulative = full.copy() if without_replacement else full
        picked = set()
        bad = 0
        for _ in range(SEATS):
            index = bisect_right(cumulative, rng.randrange(cumulative[-1]))
            if rule == "abort_duplicate" and index in picked:
                break
            picked.add(index)
            malicious, weight = weighted[index]
            bad += malicious
            if without_replacement:
                for index_after in range(index, len(cumulative)):
                    cumulative[index_after] -= weight
        else:
            accepted += 1
            unsafe += bad > LIMIT
    return accepted / draws, unsafe / draws


def cumulative_risk(single, attempts):
    return -expm1(attempts * log1p(-single)) if single < 1 else 1.0


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--trials", type=int, default=20000)
    parser.add_argument("--seed", type=int, default=4672617)
    parser.add_argument("--attempts", type=int, nargs="+", default=[100, 10000])
    args = parser.parse_args()
    if args.trials <= 0 or min(args.attempts) <= 0:
        parser.error("trials and attempts must be positive")
    rng = Random(args.seed)
    print("p,bad_nodes,rule,abort,unsafe_unconditional,unsafe_given_accepted,"
          + ",".join(f"iid_{m},union_bound_{m}" for m in args.attempts)
          + ",mc_abort,mc_unsafe")
    for pct in (1, 5, 10, 20, 33, 50):
        p = Fraction(pct, 100)
        blind_draw = float(binomial_tail(SEATS, LIMIT, p))
        for count in (1, 4, 16):
            # Hold aggregate adversarial weight fixed while splitting identities.
            # Each side has equal weights within that side. There are 96 honest identities.
            buckets = ((True, pct * 96, count), (False, (100-pct)*count, 96))
            for rule in ("with_replacement", "weighted_no_replacement", "abort_duplicate"):
                if rule == "with_replacement":
                    accepted, unsafe = 1, blind_draw
                else:
                    no_replace = rule == "weighted_no_replacement"
                    accepted, unsafe = map(float, distinct_outcomes(buckets, no_replace))
                empirical = simulate(buckets, rule, args.trials, rng)
                for exact, sampled in zip((accepted, unsafe), empirical):
                    # Fixed-seed cross-check of independent implementations.
                    scale = (exact * (1-exact) / args.trials)**0.5
                    assert abs(exact-sampled) <= 6 * scale + 6 / args.trials
                values = [pct, count, rule, 1-accepted, unsafe, unsafe/accepted]
                for m in args.attempts:
                    values.extend((cumulative_risk(unsafe, m), min(1, unsafe*m)))
                a, u = empirical
                values.extend((1-a, u))
                print(",".join(f"{v:.10g}" if isinstance(v, float) else str(v) for v in values))


if __name__ == "__main__":
    main()
