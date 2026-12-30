# ASAS paired transport recovery, 2026-12-30 UTC

Base 2270cbcc. Windows development candidate only. No release promotion.

The cached-address race can now yield a challenged but quiet UDP flight when the verified paired invitation has a lane. The separate signed-directory race signals readiness only after carrier authentication. Both retain the current UDP flight while input advances. Direct-only probes, explicit addresses and denial handling retain their existing checks. No login or user message is replayed. The existing route trace now distinguishes handshake rejection counters without printing packet contents.

Windows SDK native_application tests passed 35/35 with package test debug symbols disabled after LNK1318. The ASAS client suite passed 32 with one pre-existing offline signing test ignored. The debug test harness overflowed its default stack on the native stdio test and passed with RUST_MIN_STACK=33554432. No production stack setting changed.

The final Windows development executable SHA-256 EAB9D922C62666171B6DB0A640304862484D1F1FD394FE804160D8A15512792E used the existing authenticated C profile and the R27 installed discovery digest. Three fresh process capabilities reads on the original service returned ready via relay in 10748, 8523 and 7874 ms. These are paired sessions, not new-device onboarding.

Customer R27 showed cached UDP, relay address, home unavailable after 24 s. No new login was observed in the corresponding service log. The home status does not disambiguate DNS, TCP, TLS, relay negotiation or reachability. A signed address alone cannot make an unavailable relay usable. Do not infer an identity failure, VPN use or a successful fallback on that network. Still required before promotion are a customer-network trace and end-to-end test, measured first connection and reconnect within 1 to 3 seconds, Claude Code reply and the normal SDK platform and consumer gates.
