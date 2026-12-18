# Sparse column cost and privacy rejection

**NO-GO for routing.** AOEM e0ae6baf measures arithmetic on an explicitly
visible set of columns. Only the aggregate is changed in memory. This is
not an authorized payment format, consensus transition or durable journal.

## Structural constraint

Let S be the visible set of logical accounts updated by an execution. If
paying account i requires i in S with probability one, indistinguishable
access distributions across all possible recipients imply that for a
payment to j, the probability that i belongs to S must also be one (up
to the distinguishing advantage epsilon: the test just reads membership).
Summing these probabilities gives expected size at least N*(1-epsilon).
This argument applies to recognizable logical writes, not all schemes.
Hiding amounts, shortening keys or sampling fresh decoys does not remove
that assumption.

For a fixed recipient and k-1 decoys independently sampled without
replacement for each transaction, the expected number of extra candidates
common to two transactions is (k-1)^2/(N-1). With N=100000000 and k=27 it
is 0.0000067600000676. The chance of at least one extra common candidate
is at most this expectation. This inference is conditional on the two
transactions being known to have the same recipient. No live transactions
or identities were examined.

A replacement must break the observable logical write assumption. One
acceptance test is for the public executor to see only an authenticated
batch transition and fresh opaque entries. The party constructing the
batch must not receive a clear destination list either. A root proof
alone cannot hide inputs from its own builder. Wallet retrieval must also
avoid giving an observer a stable query key. No additional trusted party
or private computation quorum is assumed here.

## Measurements

From the delivery directory, set AOEM_MOBILE_SRC to AOEM e0ae6baf and run:

```
python build_native.py --columns
python build_native.py --columns --android --linked-opt
python sparse_columns.py --android
```

Only touched positions have independent qualification keys. N is the
logical address space, not a deployed population. The test uses three
rows per case including one NOV, half a NOV and a random 118-bit amount.
There is no signing, issuance, fee proof or real payment. Column count is
ceil(log2 N) for the negative control only. Each input costs 32 bytes of
serial plus k times (4 index + 32 key + 8192 ciphertext bytes). The
caller supplies a key lookup and parent conflict predicate. Production
would require authenticated lookups, amount consistency and zero-cover
proofs and atomic persistence of serials and the root.

| N | k | row B | distinct positions | two-way common | three-way common | batch us | split us | PKL110 cold / warm us |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
|1024|10|82312|28|1|1|12670|19560|45983 / 17579|
|1000000|20|164592|58|1|1|23803|30934|50745 / 18213|
|100000000|27|222188|79|1|1|27398|38583|39939 / 17126|

The desktop time covers reduction and projection, excluding setup, input
generation and witness export. Before scheduling across all touched bit
lanes, three same-sized cases took 182765, 321721 and 452343 us (different
random data, single observations). One execution per column had small
work slices and unnecessary re-encoding of singletons. The updated path
still validates every point before copying a singleton. Mobile receives
one 9320-byte qualification input including local test material and a
path, with no event log. Cold includes reading the pinned public count
table, opening verification and decryption. System swap deltas 0/0, 0/0,
0/83. These are recovery timings only. The prior public count table limit
remains 100000 contributions per column.

Reversed split and single-batch projections and openings matched. Duplicate
serials within and across calls and malformed final columns were rejected.
AOEM locked native-uca encrypted_columns tests passed 2/2 with 70 filtered,
including stale roots, wrong keys, counter limits and batch rollback.
This does not test spending after a node restart. The root and conflict
set in this harness are local. The AOEM implementation is source-linked.
