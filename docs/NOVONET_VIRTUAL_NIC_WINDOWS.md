# NOVONET virtual IPv4 interface — Windows x64 core candidate

## R37 managed Windows pair · 2027-01-01 UTC

Acode and ASAS can now read a host-managed pair for a dedicated, authenticated
carrier. A shared UDP listener still serves native sessions without virtual
IP forwarding. An unprovisioned machine does not require a driver. An active
carrier is required even when an adapter is present. The adapter cannot
recover a network on which all underlying paths have failed.

On each approved x64 host an administrator can use
[Set-AsasVirtualNic.ps1](../plugins/asas/service/windows/Set-AsasVirtualNic.ps1).

1. Supply `-InstallRuntimeFrom` with a local folder containing the approved
   AMD64 `wintun.dll` and `Wintun-LICENSE.txt`. Both hashes and the DLL signer
   are checked. Files go under Program Files in `NOVONET/ASAS/Wintun/amd64`.
2. Use `-Role client` on the desktop host and `-Role service` on the ASAS host.
   Supply `-LocalPeer` and `-RemotePeer` using the two existing authenticated
   transport IDs, in reverse order on the other machine. Never supply a seed,
   secret or an account number. Choose one private unused /30 outside both
   route tables and the carrier addresses. Supply the same `-ClientEndpoint`
   and `-ServiceEndpoint` in IPv4 socket syntax at both ends. Reserve the first
   host for the client and the second for the service. Check both with
   `-WhatIf` first. Provision the service before the client.
3. The host reads only its directional machine policy under
   `HKLM\SOFTWARE\NOVONET\ASAS\VirtualNic\v1`. The legacy explicit
   settings below remain exclusive. Only an already approved socket owner
   with the necessary Windows rights can open the adapter. Never elevate
   the desktop UI. The client and service must both complete a kernel
   probe on the current binding to report virtual readiness. An unavailable
   driver on a managed pair permits the normal authenticated application
   path. Missing service admission or rejected device proof fails closed.
4. To retire a policy use `-Remove` with its exact role and two IDs after
   the original session closes. Removing a policy does not revoke a device.
   No other pair, firewall rules, default route, DNS or UCA grants are changed.

Local C qualification passed both Windows kernel roundtrips and the negative
policy cases. This tested a scoped in-process pair. No two-host registry
policy or service rollout is implied.

## Historical baseline

Base SUPERVM 06665d3b, AOEM-CODE e6449832 unchanged. This feature is off by default.
The Windows endpoint uses a local Wintun driver. It has no separate network,
control plane, login, DNS service, or peer discovery. No VPN account is needed.

## Integration contract

- Opt in with the novovm-novonet virtual-nic feature. The host owns a dedicated
  single-peer NativeObjectLink, grants NVNIC001 only on an approved link, and
  partitions its existing transport budget using virtual_nic::lane. Keep the
  physical or relay carrier outside the virtual subnet. Never route the carrier
  back into its own adapter. Do not enable this on a shared mailbox listener.
- The owner must validate the current UCA device grant and peer key and agree
  on a private, unused /30 and the exact UDP endpoint pair. Check the host's
  route table for overlaps including static routes. Only the client .1 and
  service .2 host pair is supported. Do not publish either address.
- On an authorized machine put the signed Wintun 0.14.1 AMD64 DLL alongside
  the trusted executable in an administrator-controlled location. Retain its
  license. The SHA-256 check happens before opening the driver. The Windows
  privilege boundary belongs to the host. Never elevate the desktop UI.
- Call Adapter::open only after authentication. Poll Adapter::progress under
  the original owner's IO schedule using the current approved key. On failure,
  revocation or session loss drop the adapter and pending frames. Keep the
  original application login and device authorization checks on the inner path.
- A virtual interface requires a live authenticated carrier. It cannot establish
  first contact during simultaneous UDP failure and TLS reset. The observed
  R30 pair and service resets are transport observations, not attribution.

## A/C pre-login admission

The client checks its pinned service key on a live, dedicated transport.
The service requires the existing numbered device, local peer policy,
current certified grant and live proof of possession on the same transport.
Attach cannot register a device, open a login session or start a task.

Each socket owner opens its adapter. Both connected UDP sockets initiate
traffic over the approved virtual pair. A ready packet, challenge and
reply carry separate tags and the current channel binding. After the service
receives the reply and acknowledges it over the original carrier, the client
begins ordinary ASAS login. Reserve both ports for this exchange.

For an explicitly relay-only carrier profile with a provisioned peer, shared
UDP candidates cannot preempt initial attachment. Native recovery remains
eligible after login. Ordinary unprovisioned profiles retain native-first
routing. The shared listener accepts no virtual IP traffic. Application RPC
remains on NVASAS01. Do not route its carrier through the adapter.

## Local Windows qualification on top of 456f93f0

The relay crate virtual-nic feature opts the native Acode client and ASAS
service into dedicated NVASAS01 carrier lane accounting. The same total byte
budget covers application and virtual packets. Shared UDP listener permissions
are unchanged. The optional network_attach operation precedes login_begin on an already
registered numbered link. A local owner
must separately provision NOVONET_ASAS_NIC_PEER_ID (authenticated device ID),
NOVONET_ASAS_NIC_CLIENT and NOVONET_ASAS_NIC_SERVICE (IPv4 socket addresses).
No public locator or IPC field supplies these settings. Keep disabled on
unprovisioned installations. No remote driver deployment was performed.
The virtual interface requires an authenticated physical carrier.
Do not route the control connection back through that channel.

A TLS failure followed by a different failed dial previously lost the DNS
retry indication. Remember it within that attempt until a relay comes online.
No certificate, endpoint pin or DNS approval changes. This does not attribute
the customer's reset, and cannot recover a dead service or an unreachable relay.

- Valid WireGuard LLC signature and pinned amd64 Wintun DLL; local Windows
  adapter UDP roundtrip passed. Temporary adapter and /30 disappeared after exit.
- Latest test executable SHA256 DAF1821E4B3E5957A624D02F1711AEAA26B27FA45795BB5DA27EEF084E8E6CB0.
  Explicit virtual_nic_kernel_through_authenticated_link passed in 2.34 s
  including interface creation and teardown. Real Windows kernel UDP and
  1300-byte payload via the client subscription pump and authenticated loopback
  NativeObjectLink. A test-only local grant and echo peer stand in for product
  login and second host. This is not a WAN connection timing.
- Filtered network suite 40 passed, 3 ignored (including opt-in tests).
  Windows cargo check --locked --offline -p novovm-relay --features
  virtual-nic,tls-transport --bin novovm-asas-client --bin novovm-rendezvous-service passed.
- At that baseline, pending: lifecycle and packaging for a least-privilege desktop, two-host
  policy and route provisioning, activation with real ASAS authorization,
  primary UDP and relay reachability, reconnection after address change, chat,
  latency and SDK/platform acceptance. Maintenance host unavailable during checks.
  No customer change or public release.

## Windows A/C qualification, 2026-12-31 UTC

Native Windows release builds on 4d5e5dd0 with scoped network and relay
changes. The signed Wintun runtime was staged in protected directories. No
desktop installer changes. Only existing device grants and health requests.

- Earlier single-initiator probe build: native UDP client startup to ready
  1565 ms and 788 ms on a second launch after 50 s idle. Relay-only stream
  5306 ms, transport authentication 8915 ms, then network_attach accepted
  by the authorization worker but no completed virtual exchange before exit
  at 13418 ms. This does not establish firewall attribution.
- Two-initiator patch SHA-256 541E1C4B767B1DCACDB55E6F29CC0AB17E62D7BF8CF8E42638BE1FBAE3774F83.
  Client 2DC890939FC0F1531E812E6349CCC427C6D432BC7FB68C4F3EC303C925A41965.
  Service B7CB7448AD8D61D45789269D61E1E1E1CF265389575C23B8945A2C5C738AAAA5.
  UDP ready in 4564/5462 ms. Relay stream 5907 ms, authenticated at 8898 ms,
  stopped at 9801 ms before server attach. The 3 s goal was missed.
  UDP handshakes completed at 2856/2559 ms and login at 4130/3577 ms.
  The second process launch did not exercise an IP change.
- At 07:15 UTC the instrumented client authenticated over the relay in
  6328 ms, opened Wintun at 6501 ms and answered the challenge at 8063 ms.
  It had already emitted seven ready packets. Only six virtual packets had
  entered the transport queue by exit, and the service only saw ready tags.
  A successful adapter write alone cannot establish a two-way exchange.
  Send one client opener per channel, leaving challenge retries to the
  service. This preserves the original deadline and the pinned socket pair.
- The single-opener Windows client (delta SHA-256
  0A94169FAE51672B3298851CAD068154D405A5B2A4C372D0B41D3FDA3E779C90
  against e520c9bf) and the above two-initiator service completed both
  forced relay connections. Each host used a real Windows adapter. The
  service received virtual replies at 07:20:21.644 and 07:21:24.951 UTC,
  before the respective login_begin. Client elapsed milliseconds:

  | Launch | Virtual pair ready | Login complete | Capabilities |
  | --- | ---: | ---: | ---: |
  | First | 8735 | 10919 | 11888 |
  | After idle | 8338 | 10415 | 11361 |

  Both selected relay for login. First launch promoted to native UDP at
  14940 ms. Cold relay establishment alone exceeded the 3 s target.
  A forced relay start does not exercise a real UDP outage.

The original R25 desktop stayed open for a separate test. Only the ASAS
listener was restarted with a different physical interface. No system route,
firewall, or DHCP settings changed. The underlying relay may still use the
OS default route. This test does not simulate a complete ISP outage.

- Ethernet to hotspot: R25 interruption to ready 22665 ms via fallback.
- Hotspot to Ethernet: native client exit to relay ready 16347 ms, then
  another 3352 ms to native UDP. These intervals have different start events.
- Supervisor restart to observed listener readiness was 13252/12227 ms.
  Replacing the entire service tears down both carriers. These figures
  cannot qualify live in-process migration, or the new desktop package.
  Retain the authenticated relay during a listener change and validate
  replacement UDP before switching. Existing session checks still apply.

## Windows paired IPv4 replacement (source candidate, baseline f0f5e3d8)

Previously a change to just the secondary IPv4 listener could recycle
the entire ASAS child and tear down its carrier. On Windows with pwsh,
a dynamic dual-stack owner now accepts one local address update at a time
from its supervisor over a current-user named pipe. The supervisor checks
task state and adapter selection again before requesting a change. The
listener retains its primary IPv6 socket and session owner. It first binds
the replacement IPv4 socket on the existing port, then swaps readiness
and datagram I/O, invalidates the old mapping and asks for new observations.
An acknowledgement means local bind only. A bind conflict keeps the old
listener and schedules retry. Unknown pipe state uses idle-only recovery.

Scope: the supervisor still selects its configured physical adapter.
IPv4-only primary changes, loss of a family or a primary IPv6 change
do not get this fast path. The optional local test accepts explicit
ASAS_TEST_PRIMARY_V6, ASAS_TEST_WIRED_V4 and ASAS_TEST_HOTSPOT_V4 addresses
with the ignored paired_rebind_on_selected_interfaces filter. It exercises
the network owner on one host and does not measure WAN or 443 recovery.

Git handoff for A and C: preserve the existing 3011000 and 3012400 profiles.
Record both running hashes. Measure initial connect to authenticated ASAS
ready, actual carrier on UDP loss, time from interface change to authenticated
recovery, and UDP return with session continuity. Do not infer success from
local bind, a directory acknowledgement or relay availability alone. Do not
replay a task. Pending cross-host validation and the 1-3 s target must be
reported separately from these component tests.

C observation: the original physical test bound the client to Ethernet and
sent to the local hotspot listener. It hit its deadline with zero application
calls. Independent 12-byte local UDP checks (500 ms receive window) received
0/5 Ethernet to WLAN, 5/5 WLAN to Ethernet and 5/5 for each same-interface
direction, including primary IPv6. The local component test therefore binds
its physical client on the destination interface. The asymmetric result
remains open and does not establish the cause of a remote TLS failure.
No network policy was modified.

Windows evidence: both network binaries passed cargo check with virtual-nic
and tls-transport. Test-AsasNativeRoute.ps1 passed eight checks including
negative then positive acknowledgement with the same child. Four network
tests passed. The selected-interface test also passed three separate reruns
(0.87, 0.94, 0.86 seconds per test, not connection timings). This tests
authenticated IPv6 continuity during paired IPv4 replacement and local
IPv4 application delivery after replacement. No deployed A/C result yet.
