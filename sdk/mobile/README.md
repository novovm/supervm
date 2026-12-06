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
