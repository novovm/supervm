"""Planning model only. Counts all Patricia leaves, never UCA users.

Condition on one target. Poissonize the remaining uniformly hashed keys.
A compressed branch exists iff its disjoint sibling prefix is occupied.
This gives independent Bernoulli indicators under the Poisson model.
It is not an empirical distribution or an adversarial capacity guarantee.
"""
from math import expm1, fsum, isclose


def probabilities(leaves):
    assert leaves >= 1
    dist = [1.0]
    for level in range(1, 257):
        occupied = -expm1(-(leaves - 1) / (1 << level))
        dist = [a * (1 - occupied) + b * occupied
                for a, b in zip(dist + [0], [0] + dist)]
    assert isclose(fsum(dist), 1.0)
    return dist


if __name__ == "__main__":
    assert probabilities(1)[0] == 1
    print("total_leaves mean_depth p50 p95 p99 coverage_10_percent")
    for count in (100, 500, 1000, 2000, 10**4, 10**8, 10**9, 5 * 10**9):
        mass = probabilities(count)
        quantiles = [next(i for i in range(257) if fsum(mass[:i+1]) >= q)
                     for q in (0.5, 0.95, 0.99)]
        print(count, round(fsum(i*p for i, p in enumerate(mass)), 3), *quantiles, format(100 * fsum(mass[:11]), ".8g") if any(mass[:11]) else "below-float-resolution")
