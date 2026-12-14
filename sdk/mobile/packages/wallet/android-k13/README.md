# UCA32 offline verification only

Build the isolated NOVOCHAT AAR with exactly one explicit switch, -Uca32 or
-Uca32SixResearch. The selected library and parameters must match the pinned
digests. WalletSdk.verifyK13OfflineProof verifies the transaction proof and
signature only. No account creation, spending authority, MPC admission,
activation or broadcast is provided by this variant. Preserve pre-UCA32
exports solely for rejection tests. See ../UCA32-ACCEPTANCE.md.
