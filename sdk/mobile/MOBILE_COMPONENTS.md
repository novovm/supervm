# NOVOVM SDK for mobile hosts

The SDK repository entry is `sdk/mobile` in SUPERVM. Pin one SUPERVM commit
for all Rust modules used together. Android and iOS use the same protocol
implementation. Build versions are independent of original-chain activation.

| Module | Cargo package | Native entry | Version |
| --- | --- | --- | --- |
| UCA | `novovm-uca-sdk` | Android AAR and iOS C/Swift | 0.1.0 |
| NOVONET | `novovm-novonet` | Rust transport owner, Android JNI and iOS C/Swift selection helpers | 0.1.0 |
| NOV Wallet | `novovm-wallet` | Android AAR, iOS C/Swift and Rust host | 0.1.0 |
| NOV Cold Wallet | `novovm-wallet-cold` | Android AAR and iOS C/Swift | 0.1.0 |
| AOEM Crypto | `novovm-aoem-crypto` | Android NDK C SDK and Rust host | 0.2.0 |

## Identity and NOVONET

The shared Rust surface re-exports `egress`, `adaptive`, `paired` and
`recovery`. Use `egress::bind_datagram_group` with one IP family per live
destination group. Re-open on a network-generation change through the
existing host owner. On Windows only, explicitly permitted paired recovery
can use `RecoveryEgress` to select a new local interface. Keep explicit
bindings and protected routes under the host policy.

Build the NOVONET AAR with `android/build-component-aars.ps1 -NovonetOnly`
and the existing NDK, JDK and output parameters. Use
`apple/build-xcframework.sh OUTPUT_DIRECTORY novonet` on macOS. The mobile
bridge exposes the network class, transport backoff and authenticated pulse
freshness. It neither replays a message nor opens a second transport.
The OS transport mask is Wi-Fi 1, cellular 2, Ethernet 4, VPN 8 and other
16. A reported VPN takes precedence over its underlay. Missing information
does not imply a physical interface. These flags do not establish identity,
peer reachability, permission to choose a different egress or delivery.

See the [atomic first enrollment handoff](../../docs/UCA_ATOMIC_ENROLLMENT_HANDOFF.md) for the shared command, activation, historical compatibility, and cross-client acceptance. The following describes the current V1 baseline.

The [UCA interface](README.md) uses the original registration and device
commands plus the deployed NOVOCHAT login domain. A Rust host may enable
`native-client` to verify original-chain UCA proofs and borrow an existing
NOVONET endpoint during chain synchronization.

For NOVONET, the host owns one application I/O reactor, the device key, the
network generation and the send queue. Use the already selected carrier and
approved peer key with `open_mailbox`. This runs the existing authenticated
NVMBOX06 protocol on the borrowed stream. Structured mailbox/relay candidates
remain available through the original structured API. Native application
requests can attach to an existing authenticated native object link via
`NativeApplicationClientV1`. A new session authenticates again. The caller
maintains its original message/object identifier during retries.

Rust hosts can open a native relay stream through
`RelayByteStreamV1::connect_authorized` with `ProductRelayClientConfigV1`
and `ProductRelayTlsTrustV1` from `novovm-novonet`. This uses the network
core's authenticated relay selection. For a new TLS carrier on the application's
existing `TlsScopeV1`, use `open_native_relay` with the pinned remote device and
TLS endpoint keys. Finish the native bound handshake and check the current
device authorization before installing the carrier. Selection runs when opening the
stream. Resident session recovery and in-flight object continuation require
their own end-to-end evidence. The Rust API is available to native Rust
hosts. The Android JNI and iOS C/Swift entry points require integration
through the existing application network owner.

The retained object owner can call `NativeCarrierPump::resume` after a
new native bound handshake. Both peers confirm the existing logical session
and previous transport generation over the fresh authenticated carrier.
The owner rechecks device and application authorization before installation.
Live object jobs, receiver fragments, and bounded completion history remain
with `NativeObjectLink`. ACKs from the old carrier are replaced with fresh
snapshots of the receiver state. Durable business deduplication remains the
responsibility of the existing application owner.

`TlsScopeV1::run_native_relay_objects` runs the retained object owner and the
same application poller through native relay loss. Its authorized route
contains the original device and endpoint pins, the relay candidates and
an overall deadline. Hosts supply a live cancellation/authorization check
and an adoption check on each fresh bound channel. UCA hosts can reuse
`uca::authorize_uca_relay_object_adoption` to check the two device grants
against the installed verifier's finalized state, alongside application
authorization. During recovery the driver retries classified carrier I/O
failures and unavailable relay paths. Authentication and authorization
failures are returned to the owner.

On a UCA V2 chain, the Rust NOVONET component resolves a numeric destination
with `uca::resolve_uca_application_route`. This uses the retained Iroh scope
and the application's independently verified checkpoint, then returns a route
whose device key belongs to that UCA at the current verified root. Supply that
key to the existing mailbox handshake. An application listener can publish
the resolved position of its own UCA through `with_uca_application_discovery`.
Address changes trigger a fresh publication from the same endpoint owner.

NOVOCHAT's original application owner, privacy routing, attachment history,
and device acknowledgement are application integrations. Use the same
permissions and durable state from the existing host. A verified relay
`Stored` receipt confirms ciphertext custody only. A device receipt proves
delivery at the recipient under its own scope. Check each independently.

## NOV Wallet and NOV Cold Wallet

`novovm-wallet` turns exact decimal NOV amounts into integer base units (nine
decimal places). A transfer commits to chain, genesis, payer, recipient, nonce,
authorization epoch, amount and maximum fee. Select these values using the
application's existing chain and account owner. `native-client` offers
`prepare_balance`, `prepare_spend_state`, `prepare_submission` and
`prepare_receipt_observation` over its retained native client. Preserve the
same prepared transport object on backpressure. Keep the transaction ID for
receipt lookup. Use `verify_installed_receipt_proof` with a pinned installed
profile, synchronized verified headers and the proof to independently confirm
finality. A balance or receipt returned by a peer is an observation.

On the offline device, import the exact prepared transcript. Match the
locally pinned chain/genesis, payer and protected asset public key. Display the
recipient, exact amount and maximum fee. The owner's explicit approval must
match those fields. The offline signer receives the canonical message and
ML-DSA-65 context separately, then exports an ordinary signed NOV transfer.
The online host verifies it against the intended payment before submission.
UCA, NOVONET and NOV signing keys remain separate. The cold wallet has no
network dependency and takes no secret keys across its foreign ABI.

The wallet Java APIs use `WalletSdk.call(String)` and
`ColdWalletSdk.call(String)`. The matching Swift APIs take and return
`Data`. ABI 1 uses UTF-8 JSON. Binary fields are byte arrays. Amounts,
nonces, block heights and chain IDs are decimal strings to preserve integer
precision across hosts.

- Online `parse_amount` takes `nov`. The mobile dispatcher rejects the retired
  `prepare_transfer` operation. Callers must stop without requesting a signature.
- `parse_asset_account` takes `number` and returns local identity and opening
  positions for default and additional asset accounts. Use only
  `opening_position` to look up the record in a verified local index. Parsing
  does not authenticate ownership, finality, or the current receiving key.
- Offline `review` takes `scope` and `transcript`. Use independently chosen
  `scope` fields `chain_id`, `genesis`, `payer`, and `public_key`.
- Offline `prepare_signature` additionally takes `approval` with
  `recipient`, `amount_base_units`, and `max_fee_base_units`.
  `assemble` also takes the detached `signature`.
- A Rust host using `novovm-wallet` with `native-client` calls
  `finish_approved_private_payment` with the approved spend, the installed
  chain follower, and separate proof sessions from its pinned AOEM runtime.
  The host supplies a callback to its protected ML-DSA-65 signer. The SDK
  verifies the finished public wire in the separate session and returns the
  encrypted transaction and receipt digest. The same receipt still requires
  native admission and independent finality verification.
- The wallet AAR and Swift JSON entry points provide command preparation
  and offline review. Native transport and the private proving workflow are
  integrated through the Rust host.

## AOEM Crypto

UCA recovery V1 uses the English BIP-39 encoding of 256 bits of OS entropy.
`UcaRecoveryPhraseV1` validates the 24 words and their checksum. Its private
ML-DSA-65 seed is SHA-256 of the bytes `NOVOVM/UCA/root-ML-DSA-65/recovery/v1\0`
followed by the decoded 32-byte entropy, where `\0` is a single zero byte.
Use the native host's protected storage for this seed. `AoemCrypto::open_uca_recovery`
uses the pinned AOEM runtime to derive the public key or sign an existing UCA
transcript. Only the public key or signature leaves the native cryptography
owner. The wallet and UCA device keys use separate key material. The app shows
or accepts the words in its local backup UI and keeps them out of transport,
chain state, telemetry, and general-purpose JSON bridges.

Bind the original AOEM C header to the matching `libaoem_ffi.so`. Use the
signed/immutable application native library path and verify the pinned
manifest SHA-256. Rust hosts use `AoemCrypto` with that path and digest.
AOEM owns ML-DSA qualification, key generation, signing, verification, and
the UCA proof relation. The UCA verifier establishes the original-chain
domain, claim and certified root separately. Use the [iOS AOEM package script](packages/crypto/apple/build-xcframework.sh) to build the native AOEM runtime
using a Mac with the official iPhoneOS and simulator SDKs. See the
[original mobile AOEM build handoff](../../docs/NOVOVM_MOBILE_AOEM_RUNTIME_HANDOFF.md).

## Build and qualify

- UCA Android uses [build-aar.ps1](android/build-aar.ps1), while both wallet
  AARs use [build-component-aars.ps1](android/build-component-aars.ps1).
  These entry points take the installed NDK, JDK, and a build output directory.
- [issue-installed-profile.ps1](android/issue-installed-profile.ps1) derives
  the Android discovery profile from the independently pinned original-chain
  installed profile and the SHA-256 of the Android AOEM library being bundled.
  Import the exact generated bytes and their independently pinned digest into
  the application package. The host resolves `runtime/libaoem_ffi.so` relative
  to `config/discovery/installed-discovery.json` in its protected installation
  directory and checks the actual loaded library against the pinned hash.
  Preserve the base profile's chain and bootstrap pins and verify the Android
  host against the original signed discovery and finalized headers.
- [build-xcframework.sh](apple/build-xcframework.sh) takes an output directory
  and a component name `uca`, `wallet`, or `wallet-cold`. Run it with Xcode
  selected and all three Rust iOS targets installed. Integration requires
  linking the XCFramework and the supplied Swift wrapper on macOS.
- The NOVONET package is linked by the Rust host using its retained owner.
  Build against the same SDK source pin as the host; package it through the
  host's existing Android/iOS integration.
- [build-ndk-sdk.ps1](packages/crypto/android/build-ndk-sdk.ps1) packages a
  matching AOEM ARM64 Android library and its original C header after verifying
  both the library SHA-256 and the AOEM source commit.
- For a V10 Android wallet, build the runtime with the pinned FULLMAX public
  parameters included. From this directory run
  `python packages/crypto/android/build-wallet-runtime.py --aoem <clean-AOEM-checkout> --commit <full-commit> --ndk-bin <NDK-host-bin> --params <pinned-IPA-directory> --output <wallet-sdk.zip>`.
  This requires Python 3.11+, PowerShell 7, the AOEM Rust toolchain with the
  Android ARM64 target, and the Vulkan shader tools used by AOEM. The script
  verifies every embedded table in the linked ELF and the library hash in
  the SDK archive. Hardware timings require a physical device.
- Record platform and ABI, actual loaded library SHA-256, release source,
  account custody and proof verification evidence. An artifact build does not
  establish handset operation, transaction finality, or original-chain V9
  activation.
