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
