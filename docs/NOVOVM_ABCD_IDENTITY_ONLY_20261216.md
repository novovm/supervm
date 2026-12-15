# Four-host identity-only qualification, 2026-12-16

Node, ctl and client source 25838c6e0a8e71f1043eb50f3fc6a80387ff019a.
Windows x86_64 A/C/D and Linux x86_64 B, Release with iroh-transport,
novovm-exec/k13-uca32 and consensus-qualification. Tooling commit 2f6150be.
The test protocol binds four equal seats, one approved identity and no
asset allocations. It does not authorize a production genesis or legacy
asset database migration.

Chain 7875411804. The four local offline initialization receipts agree.

- Approval domain dc67267dc92d6117801f9977c2a0955f0a58e732ae8121730e1d230331dfa623
- Initial root 651d43ed1d417dfd0cc81a4030004136d152e66b7a92cb83e52d08b1967bd8e8
- Commitment 6aaeea378ac3eb7a4d6b527618cf1935baf1438d14cbfc3a7b15da711eeee54a

Owners drained, no networking or consensus votes during initialization.
C subsequently reopened the same store via existing with local-only UDP
addresses and exited successfully at H1 R0. No four-host QC was collected.

C abcd_nuap produced and verified 65,536 application authorization commands
in 218.3619595 s including signing and disk output. Index SHA-256
e1dc2ef907a29ff388f5b1a9531210b78427551ab78f1f6e1029a92a34eeb9c0.
Distinct command IDs and distinct encoded hashes both count 65,536.
No submissions. This is neither TPS nor a private payment workload.

Local Release harness only, seconds to verification: R77 10.315362,
R88 10.447732, R444 10.280896, delayed recovery 17.218558,
two failures 34.264387. These use local peers and controlled timing.
Four-host public transport, authenticated client ingress, independent
NUAP receipt proof, catch-up and strictly sub-45-second external
verification remain open. The offline profile has no RPC listener.
Do not substitute SSH reachability for native peer reachability.
