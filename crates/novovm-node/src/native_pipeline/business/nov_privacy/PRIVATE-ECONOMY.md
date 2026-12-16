# NOV private economic state review

Source base 0fc6ecc3. This worktree must not be deployed or used to initialize a chain.

## Scope of the native preview

- The candidate builds an economic subtree on the native Patricia implementation. Its local result contains a proposed root, a statement digest, supply aggregates and encrypted recovery material. It cannot issue a receipt, publish nodes, sign a genesis manifest or activate new consensus rules.
- The chain signing domain must be agreed before generating the two genesis commitments. Commit the resulting root separately in the final genesis approval to avoid a circular commitment. Never reuse a previous genesis signing domain or a previous approval.
- The two genesis outputs are ordered founder then treasury. The authorized split remains 100 million NOV each. H1 binds the founder without minting, moving fees or consuming a reward rank. Subsequent rewarded registrations reserve an enrollment request and a beneficiary binding, and insert ordered recipient and treasury outputs. They share the existing private transfer note key and recovery digest format.
- Registration issuance is derived from the protocol formula. The first 10,000 nonfounders accrue 77,800 NOV gross including 10,000 NOV in registration fees. The preview refuses the next enrollment until authenticated private sponsor or voucher spend is integrated. An identity fee has no authority to spend treasury assets.
- This is a per-transition preview, not a multi-row registration executor. Registering two rows from one snapshot must never result in two separately accepted roots. The native ordered batch must serialize the counters and check all reservations against its overlay.
- The private program refuses direct transfer binding, direct balance reads, direct spend queries and legacy UCA spend admission. The V14 program still requires historical semantics. The private transaction intake remains closed.

## First note source audit

At local main 59dc67ff and isolated 8b282c07 the four economic execution
files below match. Paths start at crates/novovm-node/src/native_pipeline.
No inference about any deployed database follows from this source review.

- service/config.rs, GenesisConfig::prepare (502–514), writes each genesis
  allocation to balance_key in little-endian form.
- service/config/uca_genesis.rs, compile_for_version (654, 699–700, 725, 792),
  initializes economic metadata and writes allocation or zero balance records.
- business/uca_registration/origin_batch.rs, stage_founder_receiving (286,
  320–340), binds the founder and enforces zero new issuance at H1.
- business/uca_registration/paid_enrollment.rs, LedgerOverlay::stage
  (248, 313–328), credits treasury and recipient balance keys. debit_sponsor
  (380, 425) uses a balance debit. Neither supplies a note or recovery body.
- The corresponding reader in service/network/discovery/join/chain_sync/
  uca_first_enrollment.rs uses balance_key in treasury_declarations (main
  1044, isolated 1062). That proof cannot establish an unspent note.

The main native node uses private_note_state_key_v1 for transfers in
business/nov_privacy/note_state.rs. A transfer already needs a spendable input.
The first private output must come from an independently approved issuance
transition with credential-bound encrypted delivery, atomic state and a
certified body archive. Do not reinterpret historical balances as notes.

## Recovery handoff

For each ordered genesis or enrollment output, the preview takes an IssueOutput
pair of PrivateNovOutputV1 and its exact recovery_ciphertext. The same recovery
length and digest check as NVNPAY applies before staging. H1 carries no output.
For genesis, enrollment and contribution settlement, Preview::recovery_count
reports the number of retained slots. Preview::recovery_at borrows the exact
ordered pair after checking the caller's expected output, the retained context
and the encrypted body digest again. Dropping the preview drops these copies.
This only supports local inspection. A wallet must source spendable outputs
from independently certified state and an authenticated archive.
Never manufacture an NVNPAY transaction or synthetic input for issuance.

Before returning a preview, the reader verifies every issued note's membership
and recovery digest against the proposed Patricia subroot. proposed_depth_at
returns its exact local depth. This can differ from the combined final state,
so the wallet must read the final path independently.

Only the recovery digest is stored in the native note leaf. The caller must
retain the original encrypted bodies for the authenticated archive. No archive
is published by this preview. A matching digest alone does not verify encryption,
UCA asset account ownership, amount openings, finality, or unspent status.

## Required before any genesis proposal

1. Agree whether the replacement chain starts from scratch or carries forward existing rights. A fresh allocation does not preserve H17 assets, numbers or device authorizations automatically. Never run two redeemable supplies. Preserve all historical evidence and rollback material.
2. Authenticate the signing domain, new treasury custody, founder and recipient viewing credentials, UCA/device grants, current epochs, nonce and fee mode. Require the full enrollment intent, execution position and payment binding under the appropriate distinct signatures. Bind the preview statement to the authenticated parent block, effective rules and exact recovery envelopes. Use hiding, non-enumerable binding commitments. A hash of a public UCA number is insufficient.
3. Verify ownership, correct amount opening, correct ciphertext and recipient recovery independently. The raw Domain preview checks arithmetic only. AllocationReview additionally requires local opening checks for genesis and enrollment. Never admit a preview as a proof. Each validator must verify the complete payment and all delivery claims against its authenticated parent. No secret sharing or external arithmetic receipt is required or accepted. Never send private openings or keys to the node.
4. Use the existing atomic proposal and receipt journal for the whole batch including supply, notes, spend markers, private recovery availability, grants and no public binding-owner index. Verify wallet path geometry at the actual combined root. No truncation, no historical direct credit import.
5. Test authorized private sponsor and one-use voucher funding, quorum failure, forged proof, wrong recipient, crash/restart, recovery, concurrent spend, independent verification and re-spend of change. Reinstallation, network activation, production broadcast and deletion of original data are separate decisions.

Unit vectors exercise state geometry and arithmetic only. They contain no user keys, accounts or valid payment proofs.

## Cross-check against main 694e60da

C and UCA independently confirmed the local and remote main tip. The four
execution files above match the pre-review SDK checkout faf00281. The most
recent genesis and paid enrollment edits on main are 8670b491 and 9a2f2e92.
Neither a registered identity nor a balance-key proof supplies a note.

AllocationReview shares the original manifest approval verifier without
executing historical balance writes. It checks the economic roles, requires
two distinct native 32-byte accounts, and reviews signed H1 and paid
enrollments in order. It only retains proposed economic nodes in memory.
The parent passed to review_enrollment is the preceding proposal root, never
a substitute for a certified block. Signed legacy transcripts do not authorize
new output commitments. No UCA grant, payment or issuance is published.
Role references and registration markers stay in local review. They must
not be exposed as hiding commitments.

The preview now places framed encrypted recovery bodies under the same root
as private note leaves. New roots are incompatible with digest-only previews.
The read-only SDK entry native::funding::recover_existing_issuance needs
an existing commitment hint, signed viewing claim, protected viewing key and
a matching certified local head. There is no fallback from absent ciphertext
to a balance lookup or a fabricated opening. Final ownership, authorization,
opening and encryption checks for issuance, commitment discovery and atomic
consensus integration with account records remain pending. Additional leaves
may change membership depths. Never truncate the returned proof.

## Isolated opening check and source privacy

AllocationReview requires LocallyOpenedIssue for each founder, treasury,
enrollment reward and enrollment fee output. This in-process helper borrows a
private opening, recomputes the protocol commitment against the exact encrypted
bytes and chain, and retains no opening or blinding. The local review compares
the owner reference to the signed manifest or verified enrollment recipient
and compares each amount to the protocol's genesis split or next reward derived
from the parent supply counter. A correct sum does not excuse an incorrect split.
Never serialize this local object. It still contains a sensitive amount and owner
reference. It is not a portable proof, authorization or recovery guarantee.
The daily allocation audit uses a separate authenticated attribution check
described below. It never infers an account from a work tag.

The prior preview encoded an 81-byte source with role, parent root, height or day,
slot index and shared statement. It paired sibling notes and revealed their order.
The v2 source leaf contains two domain-separated hashes. One reserves the private
statement slot and the other binds the source to the specific native note key.
Recovery still checks the cross-reference, note digest and encrypted body at the
same root. It rejects the prior plaintext format. Only the local planner checks
the private role and position. An arbitrary root or a fabricated pair of hashes
cannot substitute for validation of the originating transition.

This removes direct fields, not all inference. Anyone with the private statement
can enumerate positions. Ordered updates, small batches, known inputs, aggregate
counter deltas and recovery lookups may still reveal relationships. Keep all
preview state local. A public deployment needs a separate privacy review of
batching, hidden issuer authorization, beneficiary binding, recipient viewing
credentials and independent verification of recovery encryption. No existing
state is migrated or approved by this preview.

## Recipient-bound contribution review

Domain::preview_day requires one process-local ContributionRecipient per paid
allocation in the same order. Before staging any changes it checks the opening,
32-byte owner, allocation amount, exact output, recovery body framing and
nullifier-key commitment. It reads the account authority at the specified
parent root, requires active status and the current spend epoch, and verifies
the controller's viewing claim with ML-DSA-65 and the wallet viewing context.
Private openings, controller keys and per-recipient data stay off the tree.

The v2 close digest includes an ordered digest of the chain, signing domain,
absolute day, policy and number of recipients followed by each beneficiary tag,
management-key reference, SHA-256 of canonical claim bytes and note commitment.
The close must already exist at the same authenticated root. A prior unbound
close cannot qualify. The candidate transcript also binds this exact close.
Work-slice and evidence replay keys retain their existing policy-independent
domains. A controller change or different randomized signature cannot renew
previously credited work.

The authority and opening tests use isolated state vectors only. No signature
verification is mocked. Production requires independent attestation of the
actual worker and their choice of recipient when closing the day, a trusted
close writer, proof of encrypted recovery, and review of any cross-tag identity
or rounding policy. The viewing credential alone authorizes none of those.
No closing, signing, issuance, authority update or broadcast is exposed.

## Native controller and first payment prerequisites

Signed allocation review stages the existing AssetAccountAuthorityV2 record in
the same proposed Patricia root as the corresponding private issuance. H0 uses
the verified founder management and optional recovery keys. H1 reads the exact
record back and binds the founder without rewriting the authority or issuing
additional notes. Rewarded registration uses the signed receiving key at
epoch one. Existing controller pages cannot be overwritten by new allocations.
The registration review rejects a reused receiving key before moving its local
prefix. The raw arithmetic preview does not add controllers.

The native account record contains the account address and controller key
reference. It belongs exclusively in this local review until the public-state
linkage design has been qualified. No identity association or balance key is
written. No live node trusts a proposed root. The local check_proposed_recipient
compares the post-H1 root, exact opening, signed viewing credential, controller,
source record and recovery body. It cannot prove decryption or unspentness.

The economic manifest validator economic_founder_authority in
service/config/uca_genesis.rs accepts exactly one asset controller for two
allocation addresses. There is no treasury controller in those approvals.
No user key, founder credential, or address hash can supply that missing
authorization. An independently approved treasury custody rule, a binding to
the proper recovery material and the matching viewing authorization are needed.
For real spending, use a certified native state containing the controller,
the authorized issue and its encrypted body, local viewing and protected
spending keys, an authenticated nullifier absence, and untruncated witness
paths. Recheck the path budget at the combined root after adding controller
pages. No test here establishes an approved replacement genesis, asset flow,
network activation or entitlement to spend.
