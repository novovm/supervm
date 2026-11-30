# ASAS automatic NOVONET discovery

ASAS used a pinned UDP address even after the node discovery owner acquired
network-change recovery. Updating node discovery did not upgrade the ASAS client
or make the original ASAS UDP-only route reachable behind cellular NAT.

The original `novovm-asas-client` now accepts optional `discovery`, an explicitly
approved `NativeLocatorDiscoveryV1` object. It preserves `server_key`, chain,
genesis, protected device key and ASAS UCA selection. `server_address` may be
omitted in this mode. Direct profiles without `discovery` retain their original
UDP path. An automatic profile never retries the obsolete address or selects
another service/model when discovery fails.

## Shared ownership

- The directory RPC, `NVNETDS1` selection, Finished authentication and
  `NVLOCR` signed locator codecs are NOVONET's original implementations.
  The encrypted chain/instance selector is shared with node discovery.
- Each new connection queries approved bootstrap services for the pinned ASAS
  service public key. Locator signature, chain/genesis/protocol and lease must
  match. Only configured relay routes are accepted. A locator is not a login.
- The client uses the existing Iroh endpoint owner, V8 structured
  authentication and `NativeCarrierPump`/`NativeObjectLink`. The selected
  service proves the original ML-DSA-65 identity on that actual carrier.
  ASAS then runs the unchanged UCA challenge, revision and per-request checks.
- C's existing self-owned L3 owner borrows the same ASAS application route for
  its native carrier. A borrowed carrier closing cannot close the shared route.
  Direct UDP remains available. There is no WSS, HTTP relay, new Agent loop,
  detached networking process or second credential store.
- Network loss closes the client. Reconnecting obtains fresh coordinates and
  performs fresh authentication; it does not resubmit an uncertain task.

## Approved configuration

The discovery object contains `chain_id`, `genesis`, `protocol`, `nameserver`,
optional `secondary_nameserver`, optional `https_nameservers`, approved `relays`
and `seeds`. Each seed contains the existing approved ML-DSA-65 `transport_key`
and its `contact` (`IrohAddressV1`). Obtain these from the actual NOVOVM release
or reviewed installation, not an unauthenticated directory response. Directory
seeds do not replace the pinned ASAS service key. Do not copy keys or use an
isolated chain's installation just to make discovery succeed.

On C, place the reviewed discovery object in the existing self-owned service's
`asas-discovery.json`. The existing owner must already select its native+V8
carrier capability and approved relays. It signs and renews its current locator
using the same protected service key and endpoint scope. Publication responds
to endpoint changes and uses bounded directory leases; LAN IPs are not published.
This is configured capability, not evidence that a bootstrap accepted a lease.

On F, import a new reviewed ASAS profile through ACODE after its official native
client reports `automaticDiscovery:1`. ACODE rejects old executables for an
automatic profile and checks that discovery and UCA chain/genesis agree. The
connection still displays the original `novonet://` service identity. Keep the
old profile as historical evidence; do not silently edit its fixed digest.

## Build and live acceptance handoff

For this ASAS migration the human removed the physical A build dependency.
F builds and verifies its ARM64 client locally; C builds and deploys its own
matching service. Keep their existing source trees and caches, not another
branch or worktree. Focused compilation/check commands are:

```sh
cargo check -p novovm-network --features iroh-transport
cargo check -p novovm-relay --features iroh-transport --all-targets
cargo check -p novovm-node --features iroh-transport --lib
cargo test -p novovm-network --features iroh-transport closing_one_borrowed_carrier
cargo test -p novovm-network --features iroh-transport discovery_requires_approved_bootstrap
cargo test -p novovm-relay --features iroh-transport automatic_profile_keeps_service
cargo test -p novovm-network --features iroh-transport shared_application_survives_two_authenticated_carrier_connections
```

Use existing component-test AOEM material only, never C/F root keys. Continue
with the existing ASAS authentication and native application regression filters,
then build the same official ARM64 B client and C's matching native service.
Return exact source commit, contracts and executable digests. C must supply its
approved discovery public fields and report actual locator publication and
ASAS route readiness on its cellular connection. No new UCA registration or
grant is implied by this network migration.

F completed Linux ARM64 `novovm-relay --all-targets` checking and nine focused
component tests: discovery trust, borrowed route lifetime, two real loopback
QUIC carrier requests, four native client tests, native-session UCA challenge
consumption/revocation and actual AOEM ML-DSA signing with generated test keys.
These do not qualify C's Windows build, live discovery publication, original
chain login or official Codex execution. An old Linux owner test call also
needed its missing existing `first_native_listener` argument, now `None`.

F then verifies the package and imports the reviewed automatic profile in daily
ACODE. Only actual UCA login, authenticated catalog and health constitute
connection recovery. The queued two-window overlap and isolated memory-recall
tests still need real C Codex tasks and actual F Worker results. Do not call
source synchronization, config validation or component checks model acceptance.
