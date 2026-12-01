# ASAS UCA Login

## 原链签名查询定位

`novovm-native-client --asas-authority` 的配置可使用外层 `native`、`discovery` 和可选的 `v8`。在发现模式中省略 `native.node`，保留原链域、验证者集合、受保护的查询身份、运行库摘要和本地绑定。`discovery` 使用 NOVONET 现有引导配置，与 `native` 的链 ID、创世和协议摘要一致。

建立新查询会话时，客户端只查询原验证者传输公钥对应的签名节点记录，核对链域、签名和时效，并读取其中的原生查询地址。缺少可用定位时鉴权不可用。固定地址配置仍可独立使用，发现模式不会回退到它。

签名发布沿用验证者自己的节点记录。验证者须配置可验证的发现种子和可发布的实际查询地址。当前 `publish_native_query_address` 需要查询通道及具体绑定地址，通配绑定本身不足以证明公网地址可达。普通读取载体目前不提供应用授权查询。

## 已认证的本机原链状态

当验证者载体只开放公共查询时，Windows ASAS 可在验签发现配置中增加 `local_state`。配置填写 `profile`、`profile_sha256` 和 `state_dir`。两个路径均为绝对路径，`state_dir` 指向使用该安装配置持续同步原链的本机状态目录。

ASAS 通过原验证者的签名定位和原链认证读取两次在线链头，中间从本机状态树读取同一设备授权。两次查询的高度、区块哈希和状态根必须一致，并与授权使用的认证状态匹配。追赶、缓存落后、回滚或授权无效时拒绝。公开快照提供者不能作为在线链头，公开载体不接收私有授权查询。数字 UCA 继续执行既有证明校验。
## V8 数字号

ACODE 的 B 端配置可在 `uca` 下添加十进制字符串 `uca_number`，同时固定原根 `identity` 和 `genesis`。原生客户端以 `ucaOriginLogin=1` 声明支持，规范格式由 `UcaOriginV1` 验证。只有完成持钥挑战后，ACODE 才显示回执中的数字号，并核对该号码与连接配置一致。

数字号宿主的 `--asas-authority` 配置包含 `native`（原来的固定查询配置）与 `v8`。`v8` 指定绝对路径 `profile`、其 `profile_sha256`、绝对路径 `proof_directory` 和正整数 `max_age_ms`。操作者使用原生 `prove-uca-origin` 为该服务和设备生成 `NVUCAN02`，将其放到私有目录中的 `<uca_number>.proof`，公开号使用原生规范编码。原生查询仍需确认经认证的当前链头与同一终局证明的高度、区块和根一致。每次鉴权都会核对有效授权及证据新鲜度。当前根变化时应生成并交付同根的新证明。缺证明、错号、过期和撤销均拒绝；已启用数字号的宿主也拒绝省略号码的请求。

隔离 C/F 验收可在原有 `actual_uca_origin_batch_registration_and_login` 测试中设置 `NOVOVM_ASAS_V8_ISOLATED_LAB` 为 C 的私有绝对目录，只适用于链域 `781`。目录中 `peers.json` 的 `service`、`device` 是 C/F 已独立生成的 1952 字节公钥数组。测试发布真实授权和终局、导出 `.ready.json` 与官方证明 CLI 输入，并轮询原节点等候 `revoke.go`、`rearm.go`、`expire.go`、`done.go`。操作员只在相应阶段检查 C/F 结果后推进。出入参不含 F 私钥。

2026-11-25. A runs NOVOVM/ASAS and official engines; ACODE is required only on B.
Installing AOEM-CODE on A alone does not install or start the ASAS provider.

## Native Path

1. B connects through the original pinned NOVONET device identity and session.
2. A reads the UCA grant through the original `novovm-native-client`, using A's
   independently pinned node configuration, not a root/result supplied by B.
3. A issues a random, 30-second, one-use challenge binding chain/genesis, UCA,
   ASAS purpose, A service, B device, grant revision and native session.
4. B checks its pinned scope and signs with its protected device key and the
   separate ASAS login context. No UCA root key or A model token enters ACODE.
5. A consumes the challenge before verification and reads fresh grant state
   again. Only then may capabilities or task operations reach the worker.
6. Every protected request checks current state. Revocation, a new revision,
   inactive identity, expiry, unavailable observations or retired sessions deny
   access. Reauthorization requires a fresh challenge.

The state source reuses the original native SDK and query correlation. It
checks status/grant/status against one published head and rejects rollback.
This is observation from an operator-approved node, not an independently
verified portable finality proof, anonymous credential or ZK login. There is no
parallel authority database. Existing project/tool approvals remain separate.

## A Configuration

Build the existing programs from NOVOVM `main`:

```sh
cargo build --release -p novovm-node --features iroh-transport --bin novovm-native-client
cargo build --release -p novovm-relay --features iroh-transport --bin novovm-rendezvous-service
```

Keep the existing ASAS worker and `network_peers` project-policy bindings. Add
this fragment to A's existing `asas.json`, using actual absolute paths/digests:

```json
{
  "uca_authority": {
    "executable": "/absolute/novovm-native-client",
    "executable_sha256": "ACTUAL_EXECUTABLE_SHA256",
    "config": "/absolute/approved-native-read-client.json",
    "config_sha256": "ACTUAL_CONFIG_SHA256"
  }
}
```

On Windows use absolute Windows paths and `.exe`. The read-client configuration
is the original native SDK profile with pinned chain/genesis/protocol, validator
and transport keys, and protected nonvalidator query-device identity. It is not
B's ASAS profile. The host starts a read-only private pipe; no public listener,
ledger or consensus owner is added.

A must observe an already-published ASAS grant. The V4 domain needs its proper
approvals; editing an old chain's version field does not upgrade/initialize it.
This login work does not create UCA identities, sign root grants or deploy nodes.

## B And ACODE

```sh
cargo build --release -p novovm-relay --features iroh-transport --bin novovm-asas-client
```

The original B client's `--client-contract` reports `ucaLogin: 1`. Its pinned
public connection profile gains `uca` with the registered `identity` string and
the actual 32-byte `genesis` array. Existing chain ID, A public-key pin and B
protected identity path remain unchanged. No private key or model token is
imported through the UI.

Linux profiles may pin `credentials_directory` to the private directory holding
their original custody `owner-key`. The native CLI selects it before AOEM or
Tokio starts; the extension never receives the credential bytes and does not
inherit another application's credential environment. Its contract reports
`credentialDirectory: 1`. The existing custody owner still checks UID, private
permissions and symlinks. Windows profiles omit this Linux-only field.

The existing authorization owner can obtain the exact public grant selector:

```sh
novovm-asas-client --profile /absolute/B.json --profile-sha256 ACTUAL_SHA256 --uca-scope
```

This validates the protected key and derives its public reference. It opens no
network, grants no permission and does not log in. Service/device references use
the original UCA ML-DSA binding function, not transport-node fingerprints.

ACODE's account/shared-computer entry shows the native client's authenticated
UCA and exact decimal revision. Configuration import and transport handshake
alone are not UCA login. Claude and Codex use this same admission layer.

## Boundaries

- Missing A `uca_authority` preserves explicit-node mode, never labelled UCA.
  A B profile selecting UCA cannot downgrade; older B clients must be rebuilt.
- Admission lasts at most 15 minutes and is not a transferable bearer token.
  A restart or native-session change requires a new login.
- Revocation stops subsequent requests, not already-started effects; it cannot
  undo an earlier authorized edit or command.
- Automatic service discovery/common relay selection, real two-machine login
  and remote official-engine programming acceptance remain separate work.
- No NOV charging, credential migration, model training or SGM changes.

## Focused Verification

ARM64 source checks cover the original node library/query client and ASAS host/B
client. Native-session admission tests cover replay, scope tampering, expiry,
revocation and revision changes; the same suite passed with actual AOEM ML-DSA
signatures. Grant observations in these tests are fixtures, not live chain data.
ACODE type checks, public-metadata/config tests and 280/668-pixel login UI checks
passed. No remote A deployment or dual-host engine acceptance is claimed.

## 2026-11-26 validator-C / validator-F handoff

- `validator-C` is the ASAS provider. Its Windows host built the pinned-query client, Rendezvous and Node Worker. Official Claude Code and Codex reported authenticated local accounts and returned model catalogs. The existing node is running. ASAS startup, published-grant login and remote coding are pending.
- The current Windows session cannot read the running `validator-C` service configuration or create the Codex login file symlink. The existing service operator should confirm the original NOVONET owner to use, the approved native read-only profile, and the public service key and endpoint. The provider-account operator should complete the Codex link with the existing credential owner and verify access under the runtime account.
- `validator-F` runs ACODE and owns the project tools. Its session can return the authenticated device node ID, public ML-DSA-65 device key and canonical project digest now. After receiving the provider pin and approved chain/genesis, it can return `--uca-scope` for the exact grant. Send public values through the existing authorized handoff channel. Keep private profiles, identities and engine credentials on their owning host.
- The UCA grant owner publishes the matching ASAS grant. The provider verifies the published revision using its pinned read-only SDK profile. Acceptance requires a native UCA login from `validator-F` and a separate task through each official engine, with edit/build/test receipts produced on `validator-F`.

## Offline Root Preflight

The B native client's `ucaRootMatch: 1` contract supports this explicit local
comparison before registration activation:

```sh
novovm-asas-client --profile /absolute/B.json --profile-sha256 ACTUAL_SHA256 --uca-root-match /absolute/identity.sealed
```

It reads the original protected identity-purpose key under the pinned profile's
custody and qualified AOEM runtime, performs the original local pair check, and
calls NOVOVM's existing UCA binding function. Output is only `{"matches":true}`
or `{"matches":false}`. An unreadable/wrong-purpose key is an error, not a
negative match. It starts no network, does not alter the profile or key, exports
no root material and creates no registration/grant signature. Ordinary ASAS
connection never loads this root. A negative match must preserve the selector.

## Offline Native Signing CLI

`offlineUcaSigning: 1` adds explicit file-only signing to the same native B
client. These commands never start its network path or submit a transaction:

```sh
novovm-asas-client --profile /absolute/B.json --profile-sha256 PROFILE_SHA256 --sign-registration /absolute/review.json --request-sha256 REVIEW_SHA256 --identity-key /absolute/identity.sealed --output /private/new.nuir
novovm-asas-client --profile /absolute/B.json --profile-sha256 PROFILE_SHA256 --sign-application /absolute/review.json --request-sha256 REVIEW_SHA256 --identity-key /absolute/identity.sealed --output /private/new.nuap
```

Each reviewed JSON has exactly `version: 1`, a positive `execution_height`, and
`intent`: the existing `UcaRegistrationIntentV1` or `ApplicationGrantIntentV1`
JSON representation. Hash the exact reviewed bytes; paths are absolute and
non-traversing. Unknown fields, duplicate known fields, wrong digests and
invalid windows are rejected. No field or revision is inferred from a node.

NUIR uses `AoemExecFacade::sign_uca_registration_v1`, the canonical registration
message checks, root-derived identity and original ML-DSA context. NUAP uses
the existing application signer and checks the entire pinned ASAS selector,
root issuer, expected revision bounds and half-open command window. Authorize
and revoke both use the original native encoding. Both signatures are verified
locally before output. This does not prove current identity ownership, revision,
activation, publication or finality; the original node state remains authoritative.

The root is loaded only from the explicitly supplied identity-purpose sealed
file via existing custody and the profile-pinned qualified AOEM library. No raw
key input or generic signing command is added. Existing output files are refused;
Linux requires its existing private owner directory and creates mode 0600 files.
Windows retains the original private-file/reparse-point checks and deployment
ACL responsibility; this iteration does not qualify Windows execution.

Stdout contains only wire kind, byte count, SHA-256 and `submitted: false`.
The output proof includes its protocol-required public key and signature; keep
it in the approved private handoff channel, not Git or model input. No actual F
root signature is authorized by implementing the CLI. Wait for C's verified
consensus activation receipt and actual reviewed height window before production
registration or application signatures.

Targeted tests use freshly generated, protected test keys only. The ignored
`asas_client::offline::tests::protected_test_keys_sign_reviewed_nuir_and_nuap_through_cli`
requires explicit `NOVOVM_AOEM_TEST_LIBRARY` and `NOVOVM_ASAS_TEST_CLIENT` paths.
It verifies real NUIR/NUAP signatures and CLI operation without a network or chain;
it is not an ASAS login or live activation acceptance test.

## Existing-chain registration proof

`novovm_protocol::uca_registration` defines the bounded canonical `NUIR` proof. `novovm_exec` verifies it with the original qualified ML-DSA-65 owner, using a distinct registration context and an explicit original chain ID, genesis and half-open height range. The initial registration name is `uca:` plus the lowercase hex of the existing ML-DSA-65 primary-key reference. `validator-F` can compare that name to its prepared selector on its own machine without exporting root key material. Existing assigned names retain their original bindings.

This proof checks key possession. Native admission, the no-overwrite update at the published parent, a coordinated activation boundary across current validators, history replay, and the signed application grant remain required. The registration proof does not change any live policy or admit network input by itself.

The native business layer prepares the bounded `/identity/` changes after checking the admitted proof against the block and the captured parent. It refuses an existing identity or any orphan page in the identity's declared range. The new proof tag is appended to the existing account codec, and the legacy `ua_createUca` surface cannot use it. The current finalized-state writer and ASAS grant check still require activation wiring before this effect can be used on the chain.

Existing validator operators can acknowledge the upgrade work against the same chain ID, genesis and current validator-set commitment. After an executable upgrade is built, use the existing quorum rules and agree on one exact parent checkpoint and activation boundary. No activation height or validator signatures have been collected. `validator-F` is the ASAS consumer and does not acquire a validator vote by registering a UCA.

The `round_bft::wire::activation` verifier uses the existing validator set and weighted quorum. Its separately framed statement binds the first upgraded block's height, original chain/genesis/protocol, parent block and decision, parent state and receipt roots, and both business profiles. Consent is not a block vote or a recovered canonical parent proof. There is no operator signing entry or live activation from this verifier alone.

Registration candidates use a separate V5 profile and `NVCAND06` archive. Candidate reconstruction must verify the original signed command and recompute the identity effect and commitments from the pinned parent. The archive verifier checks the exact command receipt and access declarations and supplies no asset projection. The original bounded candidate pipeline verifies the registration signature and reads its declared identity pages against the candidate's parent. The archive reconstructs the same raw native body. The V5 rules also retain the existing asset execution and permit a scoped application grant from the original key of a natively registered identity.

The resident startup accepts an optional `business_activation` object with the exact `activation` statement and the sorted validator `approvals`. It verifies those approvals against the original validator set, keeps the existing genesis rules before the boundary, and checks the original canonical parent and the installed V5 rules at the boundary. The original archive recovery checks the same rule assignment when reopening the existing database. The native registration and grant paths reuse the authenticated transaction lane, the original proposal owner and canonical publication. V5 asset selection uses the current confirmed parent while its original speculative selector still uses the previous profile.

After the approved boundary is active, the original native client accepts `submit-registration <signed.nuir>` and `submit-application <signed.nuap>` against an operator-approved client configuration. A successful send is transport custody. Confirm the registration with the native UCA identity query before signing the grant, then confirm the exact application selector at the published root before enabling the ASAS route. No live chain has received this configuration.

`validator-F` confirmed that its existing protected root derives the prepared UCA name. Keep that original selector. For coordination, current validator operators should report the same finalized checkpoint and deployed binary identity once the full upgrade candidate is available. Start signing only after the exact transition is reviewed on each validator. Keep the current services on their existing policy during preparation.

### Existing validator approval

Pin the authority executable in a versioned artifact directory. A development build can replace the executable under `target/release`, which causes the original authority digest check to reject it.

Use the installed profile's verified header cache to export the preceding checkpoint with `novovm-native-client <installed-profile> activation-parent <preceding-height> <profile-sha256> <preceding.json>`. Fetch the next finalized header from the pinned native query endpoint with `novovm-native-client <client-config> activation-anchor <anchor-height> <anchor.bin>`. The latter exports certificate bytes. The approval tool independently verifies the certificate against the preceding checkpoint.

Use `novovmctl native-business-activation --node-config <resident-config> --library-sha256 <digest> --preceding-parent <preceding.json> --preceding-parent-sha256 <digest> --finalized-anchor <anchor.bin> prepare` on each operator's original configuration. Compare the same public subject digest and exact canonical checkpoint across the current validator set. The `approve --subject-sha256 <digest> --output <approval.json>` subcommand uses only that node's existing protected validator-purpose key. The `assemble --subject-sha256 <digest> --approval <approval.json> ... --output <certificate.json>` subcommand verifies the original weighted quorum and writes the value for `business_activation`. These commands inspect and prepare public artifacts. Activation still requires the original node startup and consensus path at the exact boundary.

### F preparation and C follow-up

F has generated independent protected ML-DSA-65 transport and identity-purpose
keys through the original `novovmctl native-identity` owner and exported the
native client's exact `--uca-scope`. Public material and C's next actions live
in AOEM-CODE `docs/asas/validator-F-public.json` and
`docs/asas/validator-C-next.md`; private keys and wrapping credentials stay on F.

This does not register a UCA. `business/uca_identity.rs` currently requires a
`GenesisInitializationV1` binding for application authorization; local
`UnifiedAccount` creation is not an opening through the published native tree.
The present F identity is not published. C must first query its pinned chain's
actual identity/grant state and coordinate the native registration gap with the
chain owner. Do not patch the live database, alter genesis, substitute another
UCA, issue a synthetic revision or bypass admission to make ASAS appear ready.

The C-advertised mailbox candidate timed out through F's actual ACODE connection
entry; neither native UCA login nor remote programming passed. Native identity
creation reused the existing CLI whose identity command source is unchanged;
a current CLI rebuild failed on a truncated local RocksDB archive. That failed
rebuild is not reported as passed. The ASAS B client build is independent of it.
