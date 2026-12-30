# NOVONET virtual IPv4 interface — Windows x64 core candidate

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

## Local Windows qualification on top of 456f93f0

The relay crate virtual-nic feature opts the native Acode client and ASAS
service into dedicated NVASAS01 carrier lane accounting. The same total byte
budget covers application and virtual packets. Shared UDP listener permissions
are unchanged. The login owner can request a pair only after verified login,
on the service after numbered registration and grant checks. A local owner
must separately provision NOVONET_ASAS_NIC_PEER_ID (authenticated device ID),
NOVONET_ASAS_NIC_CLIENT and NOVONET_ASAS_NIC_SERVICE (IPv4 socket addresses).
No public locator or IPC field supplies these settings. Keep disabled on
unprovisioned installations. No remote driver deployment was performed.
The feature provides a post-login packet channel, not a first-contact route.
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
- Pending: lifecycle and packaging for a least-privilege desktop, two-host
  policy and route provisioning, activation with real ASAS authorization,
  primary UDP and relay reachability, reconnection after address change, chat,
  latency and SDK/platform acceptance. Maintenance host unavailable during checks.
  No customer change or public release.
