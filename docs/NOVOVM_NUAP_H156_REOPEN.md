# NUAP H156 physical restart check (2026-12-16)

The ABCD qualification domain 7875411804 reused its H155 stores and protected identities.
Release source 5e24684880e11b105c2d9248ab10b1c6039021ce on Windows A/C/D and
Linux B. Node and online verifier pins are in NOVOVM_NUAP_H155_RECONCILIATION.md.
The plan SHA-256 was a1180f6774671587ff9fae2cac8a98b266b6466d86515c4ef845dc99caddfccc.
Scripts at 128e93f4 separate the one submission from read-only reconciliation.
Stage tests passed 4/4 using two original input files locally without sending them.

## One original command across process exit

C alone at H155 accepted one new signed NUAP. Its command ID was
8ff737cff9fc4c001da58142ea7fb5439e94cd0f8926113b8dbeabbd6dc0f669,
distinct from the prior indexed workloads. The verifier's body read grant
was scoped to H156 and the original qualification reader for one hour.
No old commands were submitted. Transport delivery alone was inconclusive.
C finished its 40 s foreground run with pending=1 and exit 0.
The synced journal matched the chain and genesis, the length and all 5513
signed bytes, and its trailing SHA-256 before and after process exit.

After C reopened with the original database, the independent online process
used --unordered via --reconcile with the pinned outbox. One block and one
command verified from the H155 parent, including QC, body order, plan and receipts.
Verification process time 147163 us, including header fetch 33294 us, QC 242 us,
body fetch and decode 11165 us, inputs/plan/receipts 6756 us. This deliberately
interrupted run carries no 45 s score or TPS. B's first invocation lacked
systemd owner credentials and failed before participation. The second used
the original qualification owner's systemd LoadCredential binding.

## Evidence SHA-256

Under C's LocalAppData NOVOVM/abcd-5e246848, excluding custody and raw transactions.

```text
3840378f1912aca456e12d90528524073a0065428d7c85558f22b2ad672a7cd3  windows/C1.json
2542b38cdad43f37b3a278a11bd203f7a4b0007c33829df3c2b667f101efadab  journal before recovery
34d7eea204d0d9e7835602db699d24958f5f6c4877a7b2d3902232bd76a1fa54  empty journal after H156
81e3d22b4324bdd4c62264001f3009f1ea5c8c0aad039dd2a84395ed174d396b  smoke156/reconcile-1797398715042826700.json
ae263f2846c952c86ff3e57731562f9dd133aa946b4d4b42e3cdc5d11c9d5bf4  linux/B2.json
0e0a3137c2cd98229ef101a36bed997b32541c049a4e51c8ca615103c250b339  windows/C2.json
6585530c2cdcb6f5e52c4891d09eea0bd8f5c24ebc3c44ba83c5fa947fa928ab  windows/C3.json
9184b9e3e24533095c8306f23819c82110ec9b24a2be5b9a6b05b7f78f16b55a  smoke156/reconcile-1797398852138907900.json
```

Remote host progress digests reported by their operators

- A b71015da28d2cd4f2146d778f9076bd80fd475a143e5401646d5d9e2e6131452
- D b1849afebb73415c9392410e7f3b84855ca116ac0ebb572f37f0596088cbc55b

## End state and limits

All four reported the same H156 block
a69aff6a865cc41f431f59601cee14a9f329cdb9bcc16d055d2f4ba4e4b2c46c
and state root a400caecae8c46246b5594e7f46487cb4a1704d7a82fea0ec4555935f811845f.
B and C full head objects matched the independent proof. All four reached H157/R0,
pending zero, execution failures zero and normal exit. A reported no rejects,
B and C each counted two network_time rejects, D two body_admission rejects.
No handshake rejects were reported. These categories do not identify the
underlying errors or account for earlier runs.

C reopened alone again for 24 seconds. The head remained identical, executed
batches and pending were zero, and read-only verification passed again in
126273 us. The 93-byte empty journal retained its checksum. The general
pending_survives_restart flag remains false for the mixed pool. Only NUAP
recovery has been demonstrated here. The earlier 1243 commands were left
untouched. Power loss, permanent disk loss and batch recovery remain unqualified.
