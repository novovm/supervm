# UCA asset account funding and recovery

Isolated development on ff15450d with AOEM 8c6811b9. No activation, signing
of a production transfer, broadcasting, new account or test balance.

## Identifying an input

Use the existing local asset slot and a synchronized InstalledNovRecipientState.
Check the account, controller key reference, chain, genesis and epoch locally.
Never export the slot, viewing seed, openings or authenticated paths in logs.
NOV has a single confidential payment path (47111085). Enrollment and
economic ledger evidence (d4835020, 9a2f2e92, 41d6fccf) do not define a
second asset or a wallet conversion operation. Never synthesize a note
from an enrollment credit. Without an authenticated private output and
its recovery material, report an unavailable spend input. Do not report
zero assets. Check the certified payment profile at the actual parent
before export. Do not fall back to a historical transfer policy.

certify_viewing_key binds the existing viewer and nullifier commitment to the
asset controller using the dedicated viewing context and rechecks authority.
Require owner confirmation. A UCA identity signature cannot replace it.
recover_holding accepts an existing NVNPAY packet and output index. It checks
the recovered opening, current membership with its recovery digest and absence
of the derived nullifier at the same head. fits_uca32_input checks input shape
only. The certified export path still needs the current authority, fee,
approval and full membership checks. Do not cache a successful spend decision.

## Reproduction and limits

Historical audit only. Run python artifacts/audit/nov-payment-authorization-review/audit-uca32-h4.py ARCHIVE_DIRECTORY against
the pinned mobile public H4 tarball and corresponding Windows readback.
The script rehashes reachable nodes against the historical root. It does not
validate finality signatures anew, identify the phone key owner or follow the tip.
At height 4 on chain 781, 80 leaves were reachable. The opening key matched
the controller at epoch 1. The archived enrollment credit was positive. Only two values had
the 32-byte length required by note_state for a recovery digest, at depths
6 and 7. Neither fits the five-branch input bound. This is an upper bound
of zero eligible inputs at H4, independent of knowledge of the hashed keys.
Never truncate paths or select commitments by searching for shallow leaves.
Recheck the actual certified parent before drawing any current conclusions.
A dedicated authenticated note tree or a revised path profile needs explicit
protocol review if the current parent exceeds the limit.

Build verify-uca32 with NOV_K13_VERIFY_DOMAIN=v14-lab-781 for this chain only.
The default executable retains its original domain. Both require a separately
pinned parent for payment verification. VK preparation alone verifies no payment.
The 32-byte Asset Account combined_packed blank layout measured 7839 rows, 107 advice, 15
fixed, 1 instance, 22 gates, 312 gate polynomials, 37 permutation columns,
876544 dense advice coefficients and FFT domains 8192 and 32768. No mobile
MSM counts, actual transform counts or payment timings follow from this.
