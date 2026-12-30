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

## Evidence and remaining work

Windows x64 test binary SHA256 956C985E91887084B867891E65B3C05F0AB0E80AB0499582A3EA71D8110BFBEE.
Built novovm-network with virtual-nic,tls-transport via cargo rustc --locked
--profile test --lib with final-crate debug info disabled after a PDB limit.
virtual_nic 3 passed (including an authenticated loopback object transfer),
1 Windows device test ignored. native_application::tests 11 passed including
that same transfer. product_overlay:: 31 passed, 2 ignored. SDK dependency
tree verified with --locked. No signed driver installed or exercised yet.
For explicit local driver qualification only, set NOVONET_TEST_NIC_CLIENT
to the first host of a verified unused private /30 and run just the ignored
virtual_nic_windows_udp_roundtrip test. Check interface removal on exit.

Still outstanding: privileged adapter lifecycle, actual Windows roundtrip,
both product endpoints enabling and negotiating the lane, an independently
reachable authenticated carrier, SDK/platform and consumer acceptance,
customer login, IP-change recovery, timing and Claude Code. No deployment
or Latest promotion. Preserve identity, authorization and chat state.
