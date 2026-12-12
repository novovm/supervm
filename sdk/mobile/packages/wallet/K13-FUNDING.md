# Native UCA32 funding and recovery

Isolated development on ff15450d with AOEM 8c6811b9. No activation, signing
of a production transfer, broadcasting, new account or test balance.

## Identifying an input

Use the existing local asset slot and a synchronized InstalledNovRecipientState.
Check the account, controller key reference, chain, genesis and epoch locally.
Never export the slot, viewing seed, openings or authenticated paths in logs.
read_ordinary_funding returns the controller, direct NOV balance in atoms and
spend nonce for one certified head. Missing data fails closed. A credit from
paid_enrollment occupies this ledger. It does not create a private output.

certify_viewing_key binds the existing viewer and nullifier commitment to the
asset controller using the dedicated viewing context and rechecks authority.
Require owner confirmation. A UCA identity signature cannot replace it.
recover_holding accepts an existing NVNPAY packet and output index. It checks
the recovered opening, current membership with its recovery digest and absence
of the derived nullifier at the same head. fits_uca32_input checks input shape
only. The certified export path still needs the current authority, fee,
approval and full membership checks. Do not cache a successful spend decision.

## Reproduction and limits

Run python sdk/mobile/android/audit-uca32-h4.py ARCHIVE_DIRECTORY against
the pinned mobile public H4 tarball and corresponding Windows readback.
The script rehashes reachable nodes against the historical root. It does not
validate finality signatures anew, identify the phone key owner or follow the tip.
At height 4 on chain 781, 80 leaves were reachable. The opening key matched
the controller at epoch 1. Ordinary balance was positive. Only two values had
the 32-byte length required by note_state for a recovery digest, at depths
6 and 7. Neither fits the five-branch input bound. This is an upper bound
of zero eligible inputs at H4, independent of knowledge of the hashed keys.
Never truncate paths or select commitments by searching for shallow leaves.
Repeat against the actual certified parent before proposing any conversion.
A dedicated authenticated note tree or a revised path profile needs explicit
protocol review if the current parent exceeds the limit.

Build verify-uca32 with NOV_K13_VERIFY_DOMAIN=v14-lab-781 for this chain only.
The default executable retains its original domain. Both require a separately
pinned parent for payment verification. VK preparation alone verifies no payment.
The UCA32 combined_packed blank layout measured 7839 rows, 107 advice, 15
fixed, 1 instance, 22 gates, 312 gate polynomials, 37 permutation columns,
876544 dense advice coefficients and FFT domains 8192 and 32768. No mobile
MSM counts, actual transform counts or payment timings follow from this.

## Proposed native conversion when no prior private transfer exists

No dispatch is enabled. Ordinary private spend requires an existing nullifier.
Never accept an empty input array or infer private funds from an ordinary credit.

1. A separate conversion intent binds domain, certified parent, account,
   current asset authority epoch, ordinary spend nonce, request ID, amount,
   fee policy, output commitment and recovery digest. Confirm on device and
   sign with the matching asset slot. Recheck current authority at execution.
2. Require independent authenticated verification of the recipient, opening,
   recovery and equality of converted atoms to private output atoms. Bind the
   proof and MPC result to that same intent. Prevent reuse of an old note
   commitment even when spent. Require an independently reviewed privacy
   policy because a direct public debit can reveal amount and account linkage.
3. Share the ordinary transfer conflict set. Check positive amount and checked
   arithmetic. Debit amount plus fee, credit the fee under existing rules,
   advance nonce, create the unique note leaf and persist recovery data and
   an idempotent receipt in one branch-local atomic transition. No spent
   nullifier until actual spend. Rejection must leave all keys unchanged.
4. Commit only through consensus. Roll back all tentative indexes on reorg.
   Recover from the finalized root, test concurrent debit, restart, replay,
   three outputs, recovery and spending change. Fail closed without a valid
   independent gate, current state and representable authenticated paths.
