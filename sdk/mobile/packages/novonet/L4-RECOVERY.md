# PCLM50 L4 recovery core candidate

Base ff6160ed, novovm-novonet 0.1.0, feature uca. Identify this candidate by Git SHA.
No installation, service activation, protocol version, state format, key or profile change.
The Android rlib is build evidence only. Rebuild the existing NOVOCHAT interop
from the same commit and lockfile. Do not splice a standalone rlib into an APK.

## Call contract

The existing sync_installed_chain_with_identity accepts the original arguments.
Success adds recovery_timing. For both outcomes call
novovm_novonet::uca::sync_installed_chain_observed with the same five arguments
and a final FnOnce(&serde_json::Value). Copy the trace before the callback
returns. Do not call both APIs for one attempt. A dropped future is cancellation,
not a completed attempt. The host records cancellation separately.

Version 1 events are ordered [static_name, microseconds_since_call] pairs, relative
to the same monotonic start for a single attempt. Never sum overlapping spans.
Missing stages have no measurement. No status text, address, profile, public key,
credential, identifier or header bytes are copied into the timing object.

* local_profile_ready includes library integrity and profile checks. checkpoint_start
  to checkpoint_end includes the writer lock and verified prefix scan. header_verified
  denotes each independently revalidated disk header. verified_prefix_hit is process local.
* discovery_start to discovery_end includes overlapping work. route_hit/route_miss,
  first_signed_locator, primary_end, secondary_end, sources_merged, candidates_ready
  distinguish the speculative path and the two source completion offsets.
* probe_start, probe_status, probe_reused or normal_route describe a scoped status
  attempt. probe_fallback includes a peer ahead of local finality. candidate_start
  begins an ordinary attempt. carrier_started, quic_dial_started, quic_candidate_resolved,
  quic_ready, carrier_stream_ready, query_entry_written, peer_authenticated and
  chain_selected are carrier progress callbacks. Not every carrier emits every event.
* status_received to finality_checked includes downloading and verifying successors.
  matched_certified_tip denotes reuse after checking height, certified block hash and
  state root. candidate_failed ends a failed ordinary attempt. sdk_error or sdk_return
  ends a completed call. Last progress is diagnostic, not a precise failure code.
* Peer authentication is a transport handshake. Measure actual UCA device/grant
  review in the original host and the first successful protected business read
  separately. Check the installed checkpoint policy and certified tip as before.
  An SDK return alone does not prove application readiness.

## Safety and test boundary

The hint is kept in memory for one profile, directory and transport identity.
Revalidate the locator's signature, time, role and domain before speculative dial.
Never persist or reuse a session key. Only a pinned route may be probed. A hint
can only request Status, never download, advance state, approve authority or deliver
business data. The ordinary merged directory must still contain the exact record.
A newer locator, absence, expiry or conflict disqualifies the speculative result.
The other source can still delay final publication. Unfinished work is dropped
inside the owner scope; no detached task, timer or background reconnect is added.

The in-process verified prefix hashes every ordered header including height and
length. A changed profile, validator pin, library digest, root directory, identity
or process restart causes full validation. A changed prefix must verify again.
A missing warm tip or conflicting certified point fails closed. Files are read
again on every pass. This reduces signature checks, not asymptotic disk reads.
No persistent rollback guarantee beyond the original trusted checkpoint policy.

The app must gate new work before pause, cancel and join active sync, close the
existing endpoint and await the socket barrier before generation or backup.
Do not retain a live endpoint or schedule retries in the protected interval.
Check per-UID TX for each interval and refuse a passing result on any packets.

## Comparison

Original QA14 SDK 0fc6ecc38, verified results SHA-256
b81e2823482527958d436a0edb8e36491c4669cc91af7f0791c69700b49ae8e9.
Ten rounds, eleven calls, one unavailable call followed by retry.
Cancel to first certified return min / median / nearest-rank P95 / max
7860 / 9265 / 18277 / 18277 ms. Both protected intervals had zero TX.
The old file does not identify cold versus hot, UCA or business-ready times.

Use recovery_stats.py with the QA14 JSON shape. Add temperature (cold or hot),
sdk_attempts (one timing object per completed invocation), uca_device_ms and
business_ready_ms for new data. Keep failed rounds with a null first_verified_ms
and failed attempts in sdk_attempts. Durations are in ms, events in us.
Keep abnormal fallback and normal runs in separate files. Record APK and interop
SHA-256, exact source commit, model, route class and failure stage without user
material. Repeat cold and ten hot cancellations and validate Direct and Relay.
Acceptance requires normal business readiness within 1 s and fallback within 3 s.
No claim of device improvement before repeating on PCLM50.

## Candidate evidence 2026-12-13

Windows dev tests with iroh-transport, discovery::join group 24 passed, 19 ignored.
Two prerequisite-dependent tests were then run explicitly. The pinned AOEM
preflight checks authenticated locators, conflict, expiry and tampered signatures.
h42_recovery_measurement copies only the network fixture headers to scratch.
With NOV_L4_PROFILE pointing to the pinned consumer-profile.json, NOV_L4_CHECKPOINT
to the 42 header directory, NOVOVM_DISCOVERY_AOEM and NOVOVM_DISCOVERY_AOEM_SHA256
to the reviewed local verifier, it compares ten pairs and rejects changed H3
and removal of H42. Windows full / warm microseconds, same certified point:

    16652/3720 16074/4001 15358/4845 17486/4277 15485/3831
    15786/3639 14828/4057 15461/3916 16156/3731 24360/3948

Median 15930 / 3932 us. First open H41 459012 us, append and reopen H42
16905 us. Not an Android connection or first-business-response benchmark.
Other local builds were active. The archive was used only for offline header
verification and never as a payment domain. No new mobile TX measurement.

Android aarch64-linux-android dev build with feature uca, NDK 28.2.13676358,
API 24, locked sdk/mobile/Cargo.lock SHA-256
C3DB8D7EA1DE51F819B614DDA5617650ED7FE01517E5BD7846BF50B9B7B7C039.
libnovovm_novonet.rlib SHA-256
8BC431F16F074251B05A5EAB01A635B8ABCB55AB7509CE5A21F0351C5E1CC380.
Underlying libnovovm_node rlib SHA-256
F2D45584337CE20720F96E20E4CEE23092770D958DF6EFAD2FCCF2ECF617EC9C.
The rlib is not a JNI library. No publication of a platform release, iOS build,
consumer deployment or device acceptance is implied.

## Optional referral completion candidate after 8af35941

Keep the same 0.1.0 SDK, API, timing schema and locks. Add the event
`optional_referral_elided` to host allowlists. It can occur once per
cancelled directory tail. Count attempts containing the event, not event
count, when measuring eligibility.

Both authenticated directories must complete all fixed GETs and each
return just the same single signed locator. Require a live record, an
authenticated matching Status and a locally ready certified tip. Disable
this shortcut with competing fallback routes. Public-reader samples
cannot replace a fixed key. Cancel only outstanding optional referral
work within the owner scope and discard unpaired public candidates.
Keep the normal merge, conflict, expiry and finality checks. A slow
mandatory lookup can still stall the operation. No timeout was reduced.

C Windows discovery/join 25 passed, 19 ignored by default. Ran the
signed locator preflight and offline H42 independently. Ten H42 paired
medians were 12744.5 us full and 3052.5 us warm. Five transport
cancellation regressions passed. These timings do not measure discovery.
For E compare identical cold and warm attempts through first protected
read, including failures, retries, pause TX and event offsets. Separate
attempts with no event from eligible attempts. QA14's four pinned keys
need not yield just one live record. No new phone result is claimed.

Longer term, seal ordered immutable header segments under an authenticated
manifest anchored to the certified tip, chain, validator policy and
rollback-protected generation. Require integrity-enforced reads and atomic
publication before skipping prefix IO. Timestamps and lengths alone are
insufficient. Keep full reread and hashing with today's file store.

Android ARM64 dev uca, same lock as above. C build digests (SHA-256)
* libnovovm_novonet.rlib CB7DBB58AFE0AE3742AE3E08BEE00663179229D6730885E02C63FDC71ED429EF
* libnovovm_node.rlib 91A48EB0AFC529C425DC42AF6F54F1749C091A8AA6D262EA5D9C386C4C447CED

## QA14 host linkage check for aeba206a

Host 0fc6ecc38 with E's timing patch and verified local dependency paths.
The Android dev build with uca-application,native-diagnostics alone linked
but had only 25 Java exports. chat-core/src/lib.rs requires tls-transport
for app_delivery_jni. Use all three features when reproducing this isolated
host. The runtime and approval policy remain unchanged.

    cargo +1.100.1 build --offline --locked --lib --target aarch64-linux-android -p novochat-core --features uca-application,native-diagnostics,tls-transport
    python -B check_qa14_core.py <libnovochat_core.so> <NDK-llvm-nm>

C ARM64 dev build with NDK 28.2.13676358 API 24, debug info and incremental
build disabled, 94 Java exports, SHA-256
9956929586BF075522827A561C223922526B22786FA5C724D147D4EF1C5B66E5.
The E interop library correctly fails as a substitute for core.
Check the existing host ABI and original deployment manifest separately.
This static test cannot attest the loaded library, the reachability of an
event, device identity, network pause, finality or recovery latency.
