# UCA offline verification with the Wallet SDK

Build the isolated NOVOCHAT AAR with exactly one explicit switch, -Uca32 or
-Uca32SixResearch. The selected library and parameters must match the pinned
digests. WalletSdk.verifyK13OfflineProof verifies the transaction proof and
signature only. No account creation, spending authority, MPC admission,
activation or broadcast is provided by this variant. Preserve legacy 20-byte
exports solely for rejection tests. See ../UCA-ACCEPTANCE.md.
