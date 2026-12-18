# AOEM FULLMAX Runtime Baseline

## Current Windows FullMax core c452939a

Core, public header and six persistence, Wasmtime and ML-DSA plugin files from AOEM c452939a71604fa84786b6298ca64f83dfb751d7.
138255872 bytes, SHA256 `ebbfd9923b547c9291507986728db72c3acacdbf2f8377b948b57e9c5e91220b`.
Windows only. KMS, HSM and zkVM plugins retained. Public product opcode 103 uses
the unified execution entry and single-use compute result API. See
`../research/uca-account-payment/delivery/INCOME.md` for actual tests.
No chain settlement, payment authorization or relationship privacy claim.

## Previous: 2026-10-14 Windows resident integer exchange

AOEM `aab3f8bb8cf5c685b8314a08378e8763fbbe83ab`, same FULLMAX features;
44,705,792 bytes, SHA256 `31306037d7e764bd93e493ff61d4c69952ed1ffc18c2663b5d2c806d815e8947`.
Same unified AOIP0 v10/AOIR0002 contract, no new C ABI. Active chunks combine
upload/dispatch/readback into one wait with resident transfer buffers accounted
against the original budget. Guards, failure latch and full precision retained.
Final original-node load: CPU 9373.16 TPS, integer 4487.81; finite samples,
CPU variance unresolved. Checkpoint results are distinct from this final binary.
Full results: `../artifacts/audit/resident-layer-exchange-20261014/`.
Linux/sidecars unchanged. Internal layer readbacks remain; no proof signoff.

## Previous: 2026-10-13 Windows guarded integer composition

Core/header AOEM `7fae6f32b7ef1c4063fe0a1f1c402a59ea6680ed`, same FULLMAX features;
44,530,688 bytes, SHA256 `d81cf004f22a4e0ad1aa2e2e4dc5f1b85078a66d4af31c9828c306baaaefebd2`.
AOIP0 v10 / AOIR0002 reuse the existing unified entry, resident outcome resources
and single-take/free contract. Local signatures are unchanged. This generic
multi-program guard/value adapter does NOT complete NOV fee/effect compilation.
17 native resource tests passed with explicit device selectors; product tests
and performance are recorded separately in the readiness tracker.
Linux and sidecars unchanged; no GPU-residency/proof/production signoff.

## Previous: 2026-10-13 Windows bounded integer dataflow

Core/header AOEM `6cedc1e35da0fbc456f9cd8b8cec8a1afb5af423`, same FULLMAX features;
44,470,784 bytes, SHA256 `f85e7ebf1fa906984f66b6e9cc4ebc9005efe636f64304c04665a3f73cb352f7`.
AOIP0 v9 input references, existing resident outcome operator, AOIR0001 final
results; generic input dataflow, not NOV policy or complete business effects.
15 native resource tests passed, including real dependency/poisoning and v7/v8
compatibility. Product validation and performance are recorded in the tracker.
Linux and sidecars unchanged. No full GPU-residency or proof signoff.

## Previous: 2026-10-13 Windows binary integer result

Core/header AOEM `8f12c805122c6e59889ce4f3352aa0541f869593`, same FULLMAX features;
44,429,824 bytes, SHA256 `9e39b9d93542f73a04cd8305bfc8d04539d6a11175f4c549276b5660959bf0c9`.
Normal integer execution uses original opcode113/AOIP0 v8 and AOIR0001 typed
result handoff, no numeric JSON materialization. v7 compatibility and opt-in
profile remain unchanged. CPU default is preserved. Linux and sidecars were not
rebuilt. No complete business plan, proof or production signoff is implied.
Current checks and remaining work are recorded in
[the product tracker](../docs/NOVOVM_PRODUCTION_READINESS_TRACKER.md).

## Previous: 2026-10-13 Windows bound-resource diagnostics and owned results

Windows FULLMAX core/header source is AOEM main
`5e555e1ab17f849a1a877fd09e24769eba06cddf`. Core size 44,400,128 bytes, SHA256
`3c65bd83fa22e50c50d2a5c1615f17d22bd47bcfe00d9da630cabb14f8936f43`.
It was built with the same complete feature list recorded below. Only Windows
core/header and their capability/provenance records changed. All Windows
sidecars and the complete Linux bundle remain at their previous recorded sources;
no all-sidecar, Linux, privacy/proof or whole-product requalification is implied.

The existing unified AOIP0 v7 resource accepts opt-in command 4 only when
`compute_checked_integer_resource_profile_v1` is true. Its separate strict v1
envelope reports the actual bound runtime's driver identity, selected-queue
timestamp properties and nullable command-range time, plus nested host costs.
Open/Run/Close and ordinary numeric results are unchanged. Old DLLs are explicitly
unsupported for this diagnostic command, without falling back or poisoning an
otherwise valid ordinary resource. Profiling is off by default. Fields are local
observations, never transaction/state/receipt/consensus commitments.

The original node's optional integer prediction path observed RTX 5090 Laptop
GPU, `10de:2c58`, discrete type 2, queue 0, 64 valid bits, 1 ns/tick. This is a
driver-reported binding after completed dispatch, not remote hardware attestation.
Each of four processes ran 64 real 1,024-row batches; GPU command range was about
0.22 ms/batch. The generic numeric-result envelope and exec readback now transfer
Value ownership, removing redundant full-result deep copies without changing
arithmetic or validation. Fees/ordered repair remain AOEM CPU; this is neither
full GPU business execution nor a business-validity proof.

Final source/build verification: FULLMAX integer 19 passed/1 ignored, timestamp
wrap regression passed, exec 61 passed/24 explicitly ignored, original node 395
passed/60 explicitly ignored, release build, root formatting and strict node/exec
Clippy passed. Actual new-DLL profile/plain equality and old-DLL explicit
unsupported behavior both passed. Pinned applicable ML-DSA vectors passed 90/90.
Original-node failures/restart, A/A/B, offline quorum/catchup/restart and full-width
integer economic repair passed on the final DLL. These are scoped local tests.

Two interleaved formal pairs, diagnostics off, original single-RPC 65,536 load:
CPU 9,639.424 → 9,735.914 TPS (opposite per-pair directions); integer
7,267.808 → 7,959.325 TPS (+9.51%, both pairs improve). All transactions successful,
zero business failures/rejections/retries/transport errors, all-four final
receipts, history/cache eviction and cold economics preserved. Integer remains
below CPU; not a stable capacity or GPU-over-CPU claim. Full samples, P95/P99,
diagnostic separation and exact binary/source hashes are in the
[current validation record](../artifacts/audit/resident-integer-device-20261013/validation.json).

## Historical: 2026-10-13 Windows core-only integer resources

Only the Windows FULLMAX core and its public header advance to AOEM main
`1bfa70372e2e60851c6d0ab972dea19678b0fa8c`. This is a mixed-source package,
not a claim that every component or platform was rebuilt from that commit.

| Component | Source and scope |
| --- | --- |
| Windows core and header | `1bfa70372e2e60851c6d0ab972dea19678b0fa8c`; generic AOIP0 v7 available |
| Windows core/plugins and kms-hsm-plugin | Unchanged `1377cd1e7c1d43a4bf81cb16a169319772cf3e84` bundle, stamp `20261004-120246`, as recorded by the previous Windows manifest and baseline below |
| Linux core, header and sidecars | Entire `1377cd1e7c1d43a4bf81cb16a169319772cf3e84` bundle retained; no AOIP0 v7 upgrade or new Linux qualification |
| macOS | Still not bundled |

Windows core: 44,412,416 bytes, SHA256
`c040a30cce119c6d8da7b6609ec1302d9210a708a70cae3ace75a99008eb0539`.
The replacement core retains the complete FULLMAX feature set:
`apfl-model-session,rocksdb-persistence,wasmtime-runtime,privacy-verify,mldsa,zkvm-executor,risc0,sp1,halo2`.
All existing sidecar files and capability families remain included. Their
retention is not a new all-sidecar qualification. Core and header provenance
must not be applied to those unchanged binaries or to Linux.

AOIP0 v7 adds bounded, context-owned Open/Run/Close resources for the existing
generic checked i128/i1024 operator through opcode 113 and AOEM state readback.
It requires an explicit true `compute_checked_integer_resources_v7` capability
and the wire/state symbols. An unsupported library is rejected, with no older
payload, CPU or alternate-device fallback. See the
[Windows capability contract](windows/ai-sgm-infer-wire-v1-capability.json).
The existing mainchain CPU route is unchanged; this generic resource facade
does not activate GPU NOV business execution, establish a business-validity
proof, restore private proving, or qualify transaction throughput.

### Historical scoped verification for 1bfa7037

- Generic v7 and existing v5 execution on the real NVIDIA RTX 5090 Laptop
  Vulkan device: one actual-backend test passed for each route.
- Original node four-process single-ingress functional regression: passed,
  2.33 seconds.
- Retired private-profile rejection regression: passed; the security boundary
  below remains in force.
- Replacement-core packaged PQ regression: 90/90 pinned applicable ML-DSA
  vectors passed. This is not FIPS certification or a new independent-interop
  qualification.
- Replacement-core resident bindings regression: 32/32 passed, including
  pure/mock cases. Mock receipt acceptance is not cryptographic proof evidence.
- CPU load regression: 65,536 successful transactions, zero business failures
  and zero rejected retries, plus recent-cache eviction and two cold recoveries;
  62.31 seconds overall. The reported execution interval was 7.733475 seconds.

The comparison used the same existing node/test executables and one load run
per DLL. These observations are not a stable throughput change or GPU speedup:

| Core | Reported TPS | Reported P95 (us) | Reported P99 (us) |
| --- | ---: | ---: | ---: |
| Previous `1377cd1e` | 8712.032 | 1105661 | 1262310 |
| Replacement `1bfa7037` | 8474.3275 | 1144044 | 1162076 |

The replacement sample was about 2.73% lower in TPS. Neither this single-pair
comparison nor the generic GPU tests establishes improved mainchain performance.
Current evidence: [load and recovery](../artifacts/audit/aoem-integer-resource-v7-20261013/load-result.json),
[single ingress](../artifacts/audit/aoem-integer-resource-v7-20261013/single-ingress-result.json),
and [pinned ML-DSA vectors](../artifacts/audit/aoem-integer-resource-v7-20261013/mldsa-acvp.json).

The all-six-sidecars-enabled installation probe timed out without output for
both cores: 61.4 seconds for the replacement and 60.066 seconds for the previous
core. The same probe executable and explicit retained plugin paths/modes were
used; only core path/hash changed. Only these test-owned processes were stopped.
This is an unqualified, inherited configuration boundary, not proof of a new
core regression or a diagnosed deadlock. See the
[observed comparison](../artifacts/audit/aoem-integer-resource-v7-20261013/sidecar-comparison.json).
The normal mainchain CPU/core configuration passed the tests above; it does not
force all plugins enabled. Source-level compatibility does not sign off that
all-plugin combination. Earlier PQ, resident, Linux and
performance evidence below belongs to its exact historical artifacts. No
all-sidecar, whole-product, cross-platform or production-performance sign-off
is implied by this scoped Windows update.

After copying the core into the SDK, original-node A/A/B recovery passed
(11.16 seconds) and offline-peer/quorum/catchup/restart passed (48.00 seconds
for the whole fixture). These are controlled local process tests, not physical
multi-machine deployment. The resident 32-case suite covers compute v2 and
storage, not a fresh semantic-graph-v3 qualification; that symbol is retained.

## Historical: 2026-10-04 private-profile containment

The previous `56e9da15` qualification below is historical, not a qualification of
this replacement binary. AOEM code source `1377cd1e7c1d43a4bf81cb16a169319772cf3e84`
withdraws the publicly forgeable op98 private profile 3. Later documentation-only
commits clarify this withdrawal without changing the built source. This is
**containment, not a restored private proof system**.

- Private profile 3: op98 wire versions 1-4 and op99 asset setup reject before
  GPU execution and state outputs; external verification rejects old AORF
  versions 1-3, including publicly recomputed digests and profile relabels.
- Profiles 1/2 remain public envelope/path diagnostics. Outputs explicitly have
  `verification_scope=envelope_integrity_only_not_zk`,
  `envelope_integrity_verified=true`, and proof/cryptographic acceptance false.
  Do not authorize assets, business execution or finality from these envelopes.
- The bundled worker, external verifier and embedded examples share corrected
  sources. Private fixtures are rejection cases, not successful proving demos.
- Original node/exec/bindings, CPU transaction/BFT/persistence paths and AOEM's
  other GPU and cryptographic capabilities are retained. No direct RISC0 product
  service was added; backend presence is not product integration or validation.

### Verified on Windows

Core SHA256: `01779fe4fc77535749d265f9ffc233d9c1486e526d9f5d0dc34fc6d49a056674`.
Canonical FULLMAX core and all sidecars rebuilt; no feature/verification skip.

- AOEM Rust security regression: 5 passed (all request/envelope versions,
  asset setup/output absence, relabel and public-diagnostic control).
- External C forged-envelope regression: 12 private variants rejected, with
  relabel/scope guards and public controls. The same C regression passes in WSL.
- Actual DLL C smoke, verifier, repeated service, worker and asset lifecycle
  pass; private worker returns the required nonzero rejection with no proof.
  Public GPU diagnostic preservation used NVIDIA RTX 5090 Laptop / Vulkan,
  explicitly not GPU business execution, private ZK or performance acceptance.
- Strict SUPERVM Rust/worker smoke passes; resident bindings 32/32 include real
  storage and compute; exec resident 3/3 are facade-contract tests, not another
  actual-backend qualification. Original node release builds.
- Two actual four-node RPC/restart regressions pass: mixed RPC 1.84s and single
  ingress 1.37s, each 7 successful and 1 business-failed finalized transaction.
  Two votes cannot publish a head. Legacy Host execution is not enabled.
- Packaged PQ regression: 3/3, ML-DSA 44/65/87 positives and negatives. This is
  not a rerun of the historical 90-vector/9-interop qualification below.

### Verified on Linux / WSL

Core SHA256: `4d06f36a67f41035661100ac0fd18c67dcae60bf2cdd5df28db33b555c538309`.
Canonical FULLMAX core, 14 core sidecar files and 6 KMS/HSM aliases rebuilt and
synchronized with source/destination hashes equal. Ubuntu 24.04 WSL2, Clang
18.1.3 and release optimization; no features skipped. Terminal-renderer failure
and build retries are preserved in the evidence, not presented as clean first runs.

- Actual new SO rejects op98 wire-v4 profile 3 and op99 setup with the exact
  retirement error, zero processed/success/write counters and all output keys
  absent before/after. External forged-envelope regression rejects 12/12.
- Linux worker rejects all 5 private jobs as unsupported, exit 1, no proof.
- Rust core regressions: bindings resident 32/32, exec facade 3/3, additional
  actual-core compute scope 2/2, ML-DSA 44/65/87 regression 3/3. Total 40 comprises
  13 actual-core and 27 pure/mock tests; this is not all-sidecar qualification.
- No new Linux node build/RPC test, physical Linux install or GPU test was run.
  WSL exposed only llvmpipe, not the target NVIDIA GPU. No CPU fallback is counted
  as GPU proof acceptance. GitHub CI has not yet qualified this package.

macOS remains absent. See platform manifests for exact hashes; never infer a
platform result from the other platform.

Evidence: [containment and host regressions](../artifacts/audit/aoem-private-proof-containment-20261004/verification.json).
No new TPS measurement, production sign-off, full feature requalification,
private asset delivery or NOV business validity proof is claimed. Restoring
private proving requires an independently verifiable, versioned cryptographic
relation; public digests or a renamed profile cannot substitute for it.

## Historical: 2026-10-01 qualification (superseded)

## Status

```text
AOEM FULLMAX Runtime Baseline 2026-10-01
= source commit 56e9da15010490ab54435ba6ab1c226f3d739176
= Windows locally qualified for the tests below
= Linux/WSL locally qualified for the tests below
= macOS pending, not bundled, not advertised as available
```

## Included Runtimes

```text
platform: windows-x86_64
library:  aoem/windows/core/bin/aoem_ffi.dll
sha256:   4de9c21853b4bebf1527f2b7d8461a3f393fcf83263e040408a0f7745b0ed463
source:   aoem/windows/manifest.json

platform: linux-x86_64
library:  aoem/linux/core/bin/libaoem_ffi.so
sha256:   88c3e7888256c6c024b0bd2aa013a75e5b51463b41b314e412a66dc5b8043675
source:   aoem/linux/manifest.json
```

The Windows and Linux runtimes were produced from the same canonical AOEM
FULLMAX source commit. Each platform package contains the generic core runtime
plus persistence, Wasmtime, zkVM, ML-DSA, and KMS/HSM sidecars.

All committed paths are repository-relative. A checkout may live on any drive
or under any workspace directory name.

## NOVOVM Integration Boundary

The current NOVOVM integration requires AOEM's generic Semantic Graph V3 and
RocksDB storage-provider capabilities:

```text
aoem_submit_semantic_graph_v3
aoem_bind_semantic_atomic_writer_v1
aoem_storage_provider_wire_v1
```

AOEM owns domain-neutral scheduling, atomic persistence, completion, and
evidence. NOVOVM remains the owner of authentication, nonce and chain-domain
validation, transaction semantics, balances, and product policy. No
NOVOVM-specific business logic is included in AOEM.

## Verified Acceptance and Scope

```text
Windows/Linux core: applicable official ML-DSA sigVer = 90/90 each
  ML-DSA-44/65/87, external pure + internal raw, 18 positive / 72 negative
  90 prehash/external-mu cases excluded, not counted as passed
Windows/Linux core: independent bidirectional/key-import interop = 9 each
Windows/Linux ML-DSA sidecar: same 90/90 subset and 9 interop cases each
Windows/Linux complete FULLMAX build = PASS (core + 14 plugins + 6 KMS/HSM aliases)
Windows/Linux packaged Host ML-DSA strict tests = 2/2 each
Windows/Linux actual AOEM compute/graph/persistence regression = 3/3 each
Windows actual signed NOV Transfer candidate regression = 5/5
```

The old DLL's rejection of valid ML-DSA-65/87 signatures is no longer an
acceptable test outcome. Host tests require all three official positives and
retain message/context/key/signature tampering and raw/pure framing negatives.
This is not FIPS certification, main-chain PQ authentication, finality TPS,
physical Linux installation acceptance, or requalification of every FULLMAX
feature. The user accepted the independently measured Linux verification
tradeoff; concurrent package builds were not used for new performance claims.

Builds used an archived committed source, not the concurrently modified AOEM
checkout. Empty workspace markers in the isolated optional zkVM/KMS manifests
only prevent Cargo from discovering the outer workspace; all five relevant
workspace/optional/guest lockfiles match the source commit. No RISC0 skip flag
or replacement guest was used. Windows KMS used identical committed source.
The later AOEM classical privacy JSON v2 commit `38f602ec` is NOT in this SDK.

## Compatibility and Known Boundaries

The Host-used ABI remains available, with required ABI=1, semantic graph V3 and
storage-provider checks. This is not a claim that every historical export is
unchanged: upstream removed the unbound `aoem_apfl_native_transfer_execute_v1`
symbol. The separate opcode 114 capability remains present. The existing
network-only opcode 114 fixture fails on both old and new DLLs because its
declared signature length does not match its appended payload; network delivery
alone is not execution success, and this test is not counted as passed.
Separately, the engine's own tiny opcode 114 single/bulk template and two
negative cases pass through both new platform C ABIs (4/4 each). This only checks that
synthetic template contract: its 32-byte token is NOT a cryptographic signature
and is never accepted as NOV authentication or finality/TPS evidence.

APFL AI now uses sealed model-session assets through `compute.ai.sgm_infer_v1`.
Legacy GPU-resident/AOAI-v0 metadata is not carried forward as a current claim;
no AI model or GPU performance was newly qualified by this crypto update.
ML-DSA notices are in `licenses/mldsa-native/`.
The legacy `validate_fullmax_host_package.ps1` still asserts that public ABI
changes are false, which already conflicted with the previous V3 manifest.
It is not reported as passing; this update uses the explicit tests above and
package checksum validation without falsifying the ABI/canon flags.

Legacy `confidential_transfer_v1` remains a same-process prove-cache profile,
not independent wallet spend authorization. The RISC0 1.2.6 guest dependency
still has the previously recorded GHSA-jqq4-c7wq-36h7 risk and is not a qualified
PQ-privacy proof baseline. This update does not claim to fix that issue.

## Pending Platforms

```text
macos-universal:
  status: pending_rebuild_not_bundled
  runtime: not included
```

## Non-Claims

```text
AOEM standalone platform service = false
NOVOVM business semantics inside AOEM = false
generic arbitrary-circuit proof = false
performance-ready claim = false
macOS runtime available = false
```
