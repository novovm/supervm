# Isolated H2 recovery and H3 review, Windows

This run creates fresh isolated H0 through H2 service stores. No existing
chain, user wallet, public broadcast or activation. Four validator services
on one host. H3 is a proposed spend, never a confirmed payment.

## Build and verification pins

* Rebuilt the H0/H2 example from AOEM 9ae7b95afa1ad9e5912d28ceb9f4d3c9cb9aba62
  using the root Cargo.toml and Cargo.lock plus the source directories in
  .github/actions/h0-library/action.yml, locked offline release mode.
  DLL SHA256 3102740A94EF21F27424B1F80CA7FC74E80338B1FB5FEC61EC471F6B4AF00574.
  Separate verify_h0_pair.py with the previously recorded 2ba1db0d vector
  and statement pin in GENESIS3-TESTS.txt accepted the original before and
  after rejecting five statement mutations and a changed proof.
* build_ten_payment.py from SUPERVM a29bcc2c, AOEM
  bced3b0d7881f8fbead1072db9201666e8d968a3, locked offline release.
  EXE SHA256 2BB76A5013F6E6D2F12382B01ECB45D361E4434A4204BC874140F59C2A0CC1B7.
  The script adjusts path length preflight and redirects timing output.
  Use the IPA parameter pin from H3-TEN.md and GENESIS3-TESTS.txt.
* Reused the isolated actual_private_reward_spend_review test host
  SHA256 45428E2749C98F0012ED71F98B38E2F8663C8986F6AD4D89C44E995A307EBCDD,
  RUST_MIN_STACK=33554432, existing ML-DSA, recovery and h3_delivery_rebuilt
  pins from GENESIS3-TESTS.txt. Host predates this change. The new plan
  comparison was type-checked separately, not executed by this host.
  These are local evidence hashes, not release approvals.

## Observations

After correcting the runtime path and test thread stack, the first run
verified the H2 request but stalled before finality. No timeout changes.
Log SHA256 95290C4D13187080CE4887DDDEE49D0AA530D4E4E54ABC3BA90B046776440DED.

On retry the four validators finalized H2, reopened original stores, rejected
repeated enrollment and recovered both rewards. H3 note depth 8, controller
depths 7 and 8. Cold prover child 3339 ms, proof 29408 bytes, payment packet
35476 bytes excluding separate delivery. Public verification 21481 us after
key preparation, nine negative checks. The delivery child failed allocating
memory during a concurrent build. The entire run failed.
Log SHA256 1C9D51B21F653A571548C792D8AA58BE07577E2D4DECD281E50454DF32DFAEF2.

With compilation stopped, a separate fresh run passed the isolated review
in 300.32 seconds. H2 accepted submit through four heads took 40264603 us.
The four stores reopened at the certified heads and rejected H2 replay.
Note depth 8, controller depths 6 and 7. Payment 1000000000 atoms, change
47999000000, fee 1000000. These are locally recovered proposed outputs.
No H3 writes. Public proof verification 17780 us after preparation, 9
negative checks. Cold prover child 3230 ms including preparation, proving
2090428 us. Separate three-output delivery generation 81422 ms, public
verification 12236 ms. Each reopened validator 0 to 3 reported directory,
parent, fee, signature, ten and delivery verified with admission=false.

| Evidence | Bytes | SHA256 |
|---|---:|---|
| Proof | 29408 | 67CACDA4251C6F3FB0B0FBDE386F72DD502EC7FD8DF04033522D124DBBEDCCD9 |
| Packet | 35476 | 1C158265AA23C2E7D710CB873C4F48820180B392DB5F7EF76BA03487991E390C |
| Delivery | 147792 | 5D6DB54336232567BE0C9C48E15A22F5CB8C5DA330D0FECFA02EF4A984D325D4 |

Serial run log SHA256 B9C80C3C34935E79630E50167900297646C176AAEA6C35ABE464A5A227FD5338.
This is a Windows qualification, not Android or four-machine consensus.

## Admission boundary

The current controller signature is checked locally. The ten-slot packet
carries an ephemeral signature. The delivery frame remains separate and
requires a hidden grant authorization bound to the same parent and payment.
Do not accept these as a substitute for the production verification suite.
No validator vote, AOEM asset commit or spend receipt is authorized by a
matching plan commitment. H2 replay refusal does not demonstrate a spent
H3 nullifier surviving restart.

## Signature coverage and activation handoff

Source reviewed at SUPERVM 7c2235b4. No H0 signing, issuance, submission,
identity-domain change or validator activation in this check. The H0 verifier
again accepted the pinned public pair vector and rejected all six mutations.
The existing serial log matched the digest above. The four cold reviews in
that log predate the plan comparison.

The Windows test below uses fresh in-memory ML-DSA-65 keys and the actual
AOEM signer and verifier. Its inputs are **transcript test vectors**. It
does not generate an H2, a proof, a payment or a protected mobile signature.
Set `NOVOVM_AOEM_TEST_LIBRARY` to the trusted package and pin
`NOVOVM_AOEM_TEST_SHA256` independently. The run used
`1B764A36C1F782425237D40446D4EA827F56A66FB341B870855D84C15ACDCE50`.

```text
cargo test --locked --offline -p novovm-exec --features k13-uca32 --test h3_authorization -- --ignored
```

| Change after signing | Controller | One-time key |
|---|---|---|
| Unchanged before and after the negative cases | Valid | Valid |
| Height, parent block or root, effect contract, nullifier, output order, fee commitment or recovery digest | Invalid | Invalid |
| Private controller epoch only | Invalid | Valid |
| Fee schedule digest only, unchanged effect contract | Valid | Invalid |

The negative checks require AOEM `InvalidSignature`. A missing runtime or
verification error cannot count as rejection. The last two rows isolate
individual signature inputs. They are not admission results. The private
request signs the intent and public digest. The one-time signature covers
the public digest, fee digest and one-time key reference. The policy must
come from the certified contract. Public verification alone cannot establish
the private authorization epoch.

### Existing interfaces and remaining work

* **Asset initialization.** `service/config/uca_genesis.rs` requires the
  independently pinned manifest and exactly one approval for each identity,
  asset management key and configured recovery key. Validator quorum cannot
  replace these signatures. Ordinary initialization rejects direct issuance.
  The private pair and `NVRWD001` reward verification and writes remain
  gated by `test` plus `genesis-pair-qualification`. A valid DLL cannot
  activate these operations.
* **Wallet and AOEM.** Keep the controller and openings private. In AOEM
  bced3b0d the ten-slot circuit explicitly disables controller and delegation
  proofs. The packed checks do not replace either relation. The active
  controller, authorized one-time signing, and three current viewing grants
  must be bound to the same parent, transition and ordered delivery data in
  an independently verifiable suite. The separate delivery frame is outside
  the current transaction plan. Do not admit it by envelope size or accept
  an uncommitted sidecar.
* **Consensus activation.** `service/config.rs` forbids an activation in
  the economic launch config. The economic template in `service.rs` starts
  at V12, V13 or V14. `review_private_payment_activation` selects V10 and
  requires a strictly newer version than its certified predecessor.
  `BusinessSchedule::verify` does not load a payment profile. Only the
  execution follower handles the terminal private replay boundary. A new
  authorized successor must pin the complete suite and parent, with distinct
  approvals totaling more than two thirds of validator weight. Preserve
  existing replay rules. No successor is assigned by this review.
* **Admission and execution.** Live consensus and peer intake exclude the
  private wire family. The typed path starts at
  `prepare_private_payment_proposal` and `BatchRequest::from_private_payment`.
  `verify_and_stage_bound` checks the captured plan and fresh keys, then
  calls AOEM `verify_batch`. That verifier does not accept the ten-slot
  offline suite. Common admission and receipt handling must consume only
  the authenticated successor profile and its committed execution result.
  A parallel intake or local review cannot supply the missing authority.

Windows checks passed for the isolated signature test, 12 protocol tests
filtered by `private_nov`, and K13 suite selection. Four targeted tests on
the previously pinned host covered payment geometry, wallet paths, current
parent authority and the certified activation boundary. No H3/H4 finality
or post-spend restart is claimed.

## Production compatibility check, 2026-12-20

The serial run log still matches the SHA-256 above. Its H2 reward opened
as 49,000,000,000 atoms. The proposed 1,000,000,000 payment, 47,999,000,000
change and 1,000,000 fee are uncommitted. The packet checksum above is
not a transaction ID. No H3 nullifier, treasury credit or B balance exists
from this run.

| Boundary | Existing inputs and first rejection |
| --- | --- |
| Custody across process exit | [First enrollment](../../crates/novovm-node/src/native_pipeline/service/uca_native_tests/application/activation/first_enrollment.rs#L466) generates the controller key locally and creates a fresh viewing key at line 530. Lines 963–996 reuse those in-memory objects after reopening node stores. The evidence directory matching this run has four databases and sealed transport and validator credentials. No protected payer backup was identified. Reopening the databases alone cannot reauthorize that spend. |
| H2 input | [Reward review](../../crates/novovm-node/src/native_pipeline/service/uca_native_tests/application/activation/first_enrollment/reward_spend.rs#L101) reads the NVRWD001 output and ciphertext. The existing [input reader](../../crates/novovm-node/src/native_pipeline/business/nov_privacy/note_state.rs#L541) checks the opening and looks up the recovery digest under the domain-bound note commitment. This input is compatible with the native note reader. It lacks Classic's 16 authenticated ring members and their public keys and curve commitments. |
| Wallet proof | The serial run requires eight actual note branches. [Wallet preflight](../../crates/novovm-exec/src/nov_payment_proof/k13.rs#L139) and [compiled capacity](../../crates/novovm-protocol/src/private_nov_k13.rs#L27) reject it at five. The general [wallet entry](../../sdk/mobile/packages/wallet/src/private_payment.rs#L81) calls [the retired prover](../../crates/novovm-exec/src/nov_payment_proof/wallet.rs#L37). AOEM [verification geometry](https://github.com/AOEM-Core/AOEM/blob/9ae7b95a/crates/ffi/aoem-ffi/src/nov_payment_wire.rs#L46) accepting a depth field does not supply a compatible prover or verify the separate delivery frame. |
| Schedule | [Payment rules](../../crates/novovm-node/src/native_pipeline/consensus/business_activation.rs#L39) use version 9 + 1. [Economic rules](../../crates/novovm-node/src/native_pipeline/business/uca_registration.rs#L133) use 12–14. Both local review and [consensus](../../crates/novovm-consensus/src/round_bft/wire/activation.rs#L64) require a strictly increasing version. Keep the historical boundary intact. A version bump alone cannot establish payment authority. |

The typed [compute path](../../crates/novovm-node/src/native_pipeline/pipeline/compute.rs#L1051)
now retains the verifying AOEM owner with its cached session. After the
bound context, fresh keys and complete proof batch pass, the same owner
hashes the ordered spent markers and outputs in one unpublished tree update.
An AOEM error aborts staging. The detached archive independently reconstructs
the root. This change grants no vote, changes no activation and writes no
new balance outside the native packet.

Before attempting H3, locate a protected controller and viewing key matching
the original certified account. If unavailable, stop this particular run.
Never replace the original reward with a fresh allocation. Require an approved
wallet and verifier pair covering the full witness, authorization and encrypted
delivery before reviewing a signed successor on the original chain. Only
then can the existing pipeline persist the payment, certify it and supply
the actual receipt and spendable output for B.

## New isolated Windows H2 with protected wallet recovery

This run used fresh chain-781 fixture stores, four loopback validator services
on one host and no existing chain. It does not recover the old H2. The current
Windows user owned the private directory outside the build cache. No wallet,
node stores or private inputs are committed.

Use the existing ignored actual_private_reward_finality_reopen_and_replay
test with iroh-transport and genesis-pair-qualification. Set
`NOVOVM_UCA_TEST_EVIDENCE_ROOT` to a fresh isolated location and
`NOVOVM_H2_NEW_WINDOWS_WALLET` to an absent absolute directory under a
restricted parent. Never point either at a live node or an existing wallet.
The wallet path is create-only. The executable checked here had SHA256
20252FAC080BCC53331CBF802B885680F9DDD85AE628BF5437DDC5719CF22E2E.
It used the 3102740A H0 pair, C9C9DAD5 recovery and 1B764A36 AOEM
pins documented above and in GENESIS3-TESTS.txt.

* Four services certified H2 root
  DB97EAC7341F3E89C873D5654B94EB9E4D7CB411CEC19E39E8D73AA9C6552603.
  All four stores reopened at the same heads. Replay of the enrollment was
  rejected by parent and position. Both recipients recovered their notes.
* The parent checked the certified account, output and recovery data. It
  supplied an expected digest separately to a new process. That process
  reopened the three purpose keys, checked their fingerprints and key pairs,
  restored the viewing key and recovered 49,000,000,000 atoms. After parent
  exit a second standalone local read also passed. The latter used a digest
  recomputed from the saved record and only checks local durability. A wrong
  digest failed. Local DPAPI does not prove freshness or cross-device recovery.
* Enrollment preparation took 74.062 s and accepted submission through
  matching heads took 40.052 s. These are H2 enrollment measurements only.
  Original test log SHA256
  78BC28B47C0D50D44669B6CE6DBA54D49D6EDF3B071E2BD3350C286EDDB3BBC6.

This covers custody of the newly enrolled user. It does not qualify the
founder or treasury wallets for later spending, authorize a payment rule
change or prove H3 double-spend rejection. AOEM a82746cb retired opcode
102. The pinned 9ae7b95a capabilities still advertise proving as false.
No payment was produced or submitted.

### Detached H2 input verification at the same root

The protected Windows enrollment above used the original
`actual_private_reward_finality_reopen_and_replay` policy with no proportional
fee schedule. Keep this distinct from the older serial H3 review and from
the separate proportional enrollment entry added in da58b4a7. No new
enrollment or rule activation took place in this check.

On the cc69d0de baseline plus the accompanying Windows test change,
`check_isolated_h2_spend_paths` used the existing read-only
`DetachedCandidateArchive` on all four retained stores under the same
independently retained H2 root DB97EAC7…C6552603 above. Supply the same
protected wallet and expected record digest as for cold recovery, the
parent directory of the four detached stores in `NOVOVM_H2_DETACHED_STORES`
and the certified root as a JSON byte array in `NOVOVM_H2_CERTIFIED_ROOT`.
Do not derive the trusted root from the wallet record.

All four stores matched the recovered output and its native issuance slot.
The protected viewing key recovered 49 NOV and matched the nullifier
commitment. The active NOV asset key matched the authenticated controller
at epoch 1. The derived spent marker was absent at this root in each
store. The note path had **7** branches and controller paths had **8, 7**.
Flipping one bit in the supplied root failed with `state node is missing`.
The independent local wallet recovery test also passed again.

* Windows test binary SHA256 5123FAE48387A7496FF76B1BB8E8177435334391EA83BA5CFBABA242384B1C9A
* Four-store log SHA256 52035DDB4427564182692BB4467961A86A90BBB8341311241A636FE8E0431008

This is historical input evidence at one known root, not a freshness or
payment proof. The SDK five-branch input limit still rejects this note.
The offline K13 export verifier and the AOEM general payment verifier
(K19 at 9ae7b95a) have distinct proof relations. A valid packet envelope
cannot substitute for matching prover and verifier support. No payment,
vote, state write or live node restart was performed.
