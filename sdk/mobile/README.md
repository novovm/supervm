# NOVOVM UCA SDK 0.1.0

Use this SDK to prepare canonical ML-DSA-65 signing requests and prepare the login challenge transcript and encode signed
UCA registration, device authorize, revoke and atomic-replacement commands.
Android and iOS wrap the same Rust implementation. A product supplies its own
protected UCA signer and borrows its existing NOVONET connection. The SDK never
asks for a secret key. It does not submit state transitions.

## Install

- Rust hosts depend on `novovm-uca-sdk` at a pinned SUPERVM commit. Enable
  `native-client` to use the installed-profile verifier and chain synchronization
  in-process. Both use the production NOVOVM owners.
- Android arm64/API 24 and later import the assembled AAR. Use
  `org.novovm.uca.UcaSdk.command(String)` from Kotlin or Java. Build on Windows
  with NDK r28c and a JDK with `javac` and `jar`.

  ```powershell
  & ./sdk/mobile/android/build-aar.ps1 -NdkRoot $ndk -JdkRoot $jdk -OutputDir $out
  ```

- iOS builds device and simulator slices on macOS with Xcode and Rust 1.100.1
  targets `aarch64-apple-ios`, `aarch64-apple-ios-sim` and `x86_64-apple-ios`.
  Link `NOVOVMUcaNative.xcframework` and add the accompanying
  `NOVOVMUca.swift` to the app target. Call `NOVOVMUca.command(Data)`.

  ```bash
  bash sdk/mobile/apple/build-xcframework.sh "$out"
  ```

## ABI 1

Use bytes in JSON as integer arrays. The `prepare_registration` call takes
`public_key` (1952 bytes) and `request` with `chain_id`, `genesis` (32 bytes),
`valid_from_height` and `valid_until_height`. The identity and registration
binding are derived from the public key by the existing UCA rules. The final
human-readable number comes from independently verified chain evidence.

For a device action, call `prepare_device_command` with `public_key` and
`intent` using the official `ApplicationGrantIntentV1` schema. The intent
commits to the chain, UCA, application, service, device, expected grant revision
and command validity. The `ReplaceDevice` action requires both device
revisions and issues one atomic command. Use zero for grant expiry only where
the trusted chain verifier confirms V9 is active. A command's bounded validity
window is a separate protocol field.

The preparation result is `{"result":"sign","request":{"context":[...],"message":[...]}}`.
Pass the external pure ML-DSA-65 context and message to your protected signer as
separate byte arrays. Then call `encode_registration` or
`encode_device_command` with the same inputs and the resulting 3309-byte
`signature`. The result is `{"result":"encoded","command":[...]}`.
Encoding checks structure only. Use the normal native admission route and
verify the same intent's finalized result or proof before enabling access.

### First enrollment command preparation

`prepare_first_enrollment` takes `root_public_key`, `device_public_key` (1952
bytes each) and `request`. Include the existing registration request under
`registration`, the 32-byte `application` and `service` scopes, and
`expires_at_height` under `request`. The `sign_first_enrollment` response
contains `root` and `device` signing requests. Both sign the same message
with distinct ML-DSA-65 contexts. Pass each request to the corresponding
protected signer. Call `encode_first_enrollment` with the same inputs and the
3309-byte `root_signature` and `device_signature` to produce one `NUIR` command
with version byte `0x04`.

These operations prepare the wire format for the approved first enrollment
design. Enable mainnet submission only after the shared node admission and
execution rules, activation, and finalized binding proof are available. See
[the implementation handoff](../../docs/UCA_ATOMIC_ENROLLMENT_HANDOFF.md).

### Founder first block

Use `prepare_founder_enrollment` only for the founder named in an approved
economic genesis. Pass the same public key fields as first enrollment and
a `request` containing the approved `chain_id`, `genesis`,
`receiving_account`, `receiving_public_key` and `treasury_account`.
The SDK selects height one and the persistent NOVONET self-device scope
used by NOVOCHAT. Sign the root, device and receiving transcripts in their
respective ML-DSA-65 domains. Pass all three signatures to
`encode_founder_enrollment`. The genesis-approved receiving account pays no
fee and is bound by its own signature in the same command.

A Rust host using `native-client` can call `verify_founder_credentials` with
the signed command and both proof envelopes. It verifies the finalized UCA
and its original device grant together with the receiving number and its
ML-DSA-65 public key. Both proofs must bind to the same certified block and
state root. Use the current locally verified grant when making a login
decision after replacement or revocation.

### UCA V2 addresses

An enrollment yields two proof indices of one finalized transaction.
`ProofPositionV2` stores the block height, the transaction index and the proof
index. Index 0 is the permanent UCA number. The default receiving number is
that complete decimal number followed by the position with index 1. Both
positions and the enrollment digest are verified against the same state root.
Keep the numbers as strings across Kotlin, Swift and Flutter.

The native client can resolve a UCA in independently synchronized state and
authenticate the current NOVONET device against that addressed UCA. The
receiving number and the full ML-DSA-65 payment public key resolve to the same
certified account. Neither routing hints nor a peer address substitute for
current UCA authorization.

### Economic enrollment and 1 NOV vouchers

Use `prepare_paid_enrollment` for the economic genesis after the founder
block. Send `first_enrollment` (the unsigned settings accepted by
`prepare_first_enrollment`), the root, device, and receiving public keys,
the certified `treasury_account`, and the optional `sponsor` intent.
Sign the returned transcripts with their respective key owners.
The root and device transcripts cover the first receiving key so a forwarded
enrollment cannot be redirected to another wallet. The receiving signature
proves possession of the payment key. A sponsor signs only the fee debit.

Call `encode_paid_enrollment` with the same request, all three signatures,
and the optional signed sponsor. Rows in the reward tiers use no sponsor.
After those tiers, a `Direct` sponsor pays 1 NOV from an existing account.
A `Voucher` sponsor uses a dedicated account separately funded with
exactly 1 NOV. It must have an unused nonce of zero and sign for this
enrollment. The original asset-account nonce is consumed with the fee,
the identity, and the first receiving record in the same finalized block.
Fund a fresh account for each voucher.

After synchronizing independently verified chain state, call
`InstalledUcaAuthority::prove_economic_enrollment` with the original signed
command to export both envelopes in proof-index order. The client resolves
the actual transaction position from certified state. A request absent from
that state yields no proofs. The same export handles founder and ordinary
enrollment.

Use `native_client::verify_paid_credentials` to check both finalized
credentials against the same state root. The verified receiving result
returns the payment public key, numeric receiving reference and account.
The native client exports and verifies an NVECON03 aggregate proof.
Pin the economic domain independently from approved genesis materials. It is
the 32-byte digest returned by the private economy domain calculation over
chain ID, signing domain and the ordered founder and treasury owner references.
Using raw bytes, calculate each owner reference as
`SHA256("NOVOVM/private-note-owner/v1\0" || 0x20 || account_bytes)`.
The pin is `SHA256("NOV/private-economy/v1\0" || u64be(chain_id) || signing_domain || founder_ref || treasury_ref)`.
Here `\0` denotes one zero byte. Pass the final digest as 64 hex digits.
Never use a digest supplied solely by the proof publisher.

```text
novovm-native-client <installed-profile.json> prove-native-economics <profile-sha256> <finalized-height> <proof-file> <economic-domain-hex>
novovm-native-client <installed-profile.json> verify-native-economics <profile-sha256> <finalized-height> <proof-file> <economic-domain-hex>
```

The verifier checks finality, the selected height, the private supply leaf,
the settlement cursor or its absence, and absence of the retired economic
ledger at that root. It reconciles issuance with genesis, the enrollment
schedule and actual contribution issuance. Monetary totals are decimal
strings. This proof does not certify subscription prices, treasury balances,
view authority or ownership of any output. NVECON01 and NVECON02 cannot
substitute for it. The public treasury balance commands are retired.

For `novovmctl native-genesis node-enrollment`, pass
`--treasury-account <64-lowercase-hex-digits>` from the approved manifest.
The client combines it with the authenticated founder receiving account to
locate supply before selecting the fee source. No private key is needed for
the aggregate proof. Recover each delivery with the authorized wallet at the
same certified root.

The crypto SDK's `EnrollmentVoucherV1` generates the bearer QR, derives
its unique funding target, parses the scanned payload against the installed
chain, and signs the exact paid enrollment. Use the public funding target's
`prepare_funding` method to attach the account descriptor to the ordinary
one-NOV transfer before the payer signs. Before releasing the QR, use
`InstalledUcaAuthority::verify_enrollment_voucher` with the voucher public key
from the funding target. Sync first and confirm the balance, original controller
and unused nonce at the latest independently certified local state root. The native Client command
`verify-enrollment-voucher <profile-sha256> <raw-voucher-public-key>` performs
the same check. The QR stays in protected custody.
The native protocol has no USD checkout. Seller-side payment confirmation,
funding, secure delivery of the coupon credential and the mobile QR scanner
must be integrated before enabling external purchase in the product. The
secret coupon credential belongs in local protected custody.

NOVOCHAT uses `novochat_device_selector` with the application ID returned by
`novochat_application_id_v1`. The application ID is SHA-256 of ASCII
`NOVOVM/NOVOCHAT/application/v1` followed by one zero byte. The service and
device fields are the existing ML-DSA-65 UCA key references. Supply the actual
application service key authenticated under the product's trust policy and the
device key that signs the session challenge. The same selector is used for
authorization, current-grant query, proof and login.

On an existing NOVONET native application lane, use
`NativeApplicationClientV1::authenticated_peer()` to obtain the other end.
The selected verifier supplies its own application peer key inside that lane.
Use `authenticates_mldsa65_key` to match the key to the authenticated peer,
and apply the product's verifier trust policy before building the selector.
The verifier uses its own service key and the authenticated client session.
Use `AuthenticatedApplicationPeerV1::channel_binding()` on both ends for the
challenge's `session_binding`. Recheck the live session and the current
independently finalized grant at verification, and consume the challenge once.

Use `prepare_device_challenge` with the domain `novovm` for the ecosystem
protocol, or explicitly `legacy_novochat` for the previously deployed
NOVOCHAT transcript. The relying service sets the required domain for its session. The challenge carries `grant_id`, `revision`,
`finalized_height`, `state_root`, `session_binding`, `nonce`, and
`expires_at_ms`. Scalar fields are signed as big-endian u64 and the other fields
are 32 bytes. A challenge deadline applies only to that one attempt.

The current Android and iOS wrappers cover preparation and encoding. Host code
continues to own challenge issuance, authoritative login verification, replay protection, signer
and built-in transport. Read-only historic registration and current device
authority have different semantics. See the installed verifier when using the
Rust host API. Keep transport delivery, node admission and independently
verified finality as distinct product statuses.

## SDK modules

See [NOVOVM SDK mobile components](MOBILE_COMPONENTS.md) for the shared
NOVONET, NOV Wallet, NOV Cold Wallet and AOEM Crypto module APIs and build
entries.


### UCA V2 的 NOVOCHAT 本机授权

移动端可调用 `novochat_local_device_scope`，传入 `chain_id`、`genesis`、`identity` 和公开的 `device_public_key`。返回值的 `selector.application` 和 `selector.service` 可直接用于 `prepare_paid_enrollment` 和 `encode_paid_enrollment` 的同一份请求。该用途由 UCA 持有人授权，不需要连接服务端获取公钥。首台设备的 NOVONET 授权由新创世规则在同一交易中建立。随最终身份凭据返回的 `initial_device_scopes` 已作为历史状态验真，登录和重连仍以当前已验终局判断授权代次。
