# Genesis III current ordinary NOV payment gate / 2026-12-17

**NO-GO.** Ordinary private transfers have no MPC phase, secret-share export,
worker selection, worker signature or external arithmetic verdict. No
alternative for missing proof evidence is allowed. This supersedes every
older payment requirement below. Validator consensus and independent
verification remain mandatory. No live H3 settlement is enabled by this change.

1. The wallet keeps openings, viewing material and spend authorization private.
   Bind the one-time ML-DSA-65 signature to a canonical, versioned statement
   covering the transaction and all ordered delivery claims. Freeze the suite
   and its public inputs before enabling dispatch.
2. Every validator must independently reconstruct the authenticated parent,
   domain, current fee policy and authorization conditions. Verify a public
   proof of active hidden spend authority, input membership, value ranges,
   conservation, exact fee with bounds and rounding, nullifier derivation,
   approved recipient grants and recovery ciphertexts for all outputs.
   Bind these relations to the same hidden notes and public commitments.
   Local wallet checks do not establish this for a third party.
3. Recheck freshness and reject duplicate nullifiers and output commitments
   across the whole batch. Atomically persist spends, outputs, fee, recovery
   data and directory transition. Verify finality, archive replay, cold
   double-spend rejection and a second payment from change.
4. Production still needs scalable hidden membership and authenticated
   directory growth. The staged directory and ten-slot test are limited.
   A verifier accepting a false hidden statement is no longer assumed to
   be caught by another secret computation. Repeating the same verifier
   across validators does not supply that guarantee.

## Historical evidence and superseded requirements

The following dated entries preserve prior tests and open issues at the
time of each run. Rep4 tools under mpc/ are archived research only.

## 2026-12-17 / H3 cold parent review and batch fees

**NO-GO.** The four local stores and the prior physical Rep4 run are
different runs with different inputs. Do not combine them into approval.
The new validator review takes public bytes only. It checks unspent keys,
fee policy from local configuration, signature, ten-slot proof and ordered
delivery evidence at the certified H2 parent. The directory preview stages
all four issued outputs from H0 and H2 against that parent. No signed block
contains this preview. Its tiny layout forces rollover for this check only.

Before H3 writes, require independently authenticated policy and private
authorization at each MPC seat, bound to the same note, parent, nullifier,
packet and ordered delivery claims. Bind both evidence frames to a canonical
signed transaction and authenticated admission receipt. The existing blinded
view claims alone do not establish current grant membership. Integrate the
directory transition into issuance and spending with hidden membership,
directory expansion and a single global spent set. Require actual H3 finality,
cold replay rejection and H4 spend of change before reporting circulation.

See delivery/README.md and mpc/h3_batch.md. The cached verifier and loopback
SIMD results are qualification only. The updated physical launcher reports
numeric phase counters when available. It does not attribute setup to TLS,
routing or process startup separately. No new physical latency claim.

## 2026-12-16 / H3 delivery and segmented witness qualification

**NO-GO.** Three private payment delivery proofs now verify independently
against the ordered commitments and ciphertext digests in qualification.
The holder also checks the signed viewing claims at the certified parent.
This does not let third parties verify hidden grant membership. The blinded
claim still needs a proof of current authority under the same parent, with
authorization, note and nullifier bound to the same hidden witness. Keep
production dispatch closed. The payment packet and delivery frame are
separate. Do not infer a new signed wire format from their combined size.

The segmented index exercises append, rollover, restoration and witness
refresh on H2 and proposed H3 notes. It does not contain all H0 notes or
authorize spending. A production design must bind the authenticated directory
and count to the native state transition, prove hidden membership, handle
directory growth and preserve a single global spent set. No depth is frozen.

All four physical h3_fee players returned bit=1 with admission=false.
See mpc/H3-ABCD.txt. The result covers arithmetic only. Require independent
state, fee and controller reconstruction at every seat, verification of the
same packet and delivery evidence, and an authenticated admission receipt.
No H3 mutation, finality, cold replay rejection or H4 spend of change yet.

## H3 ten-slot packet and policy-aware Rep4 arithmetic

**NO-GO.** The H3 qualification now runs the same H2 reward through a ten-slot
proof and the h3_fee loopback arithmetic program. This closes the fixed fee
mismatch for that program only. See mpc/H3-FEE.md and H3-TEN.md.
The original distributed U32Q adapter remains incompatible. Do not count
locally supplied approval and state shares as independent asset admission.
Production dispatch, authenticated per-seat policy selection, three private
delivery proofs, broad path coverage, atomic H3 finality and H4 remain open.
The H2 finality stall recurred once. No timeout or consensus changes.

## 2026-12-16 / Ten-slot proof from reopened H2 reward

**NO-GO.** Supersedes the missing founder record and local proof items below.
Both signed initial viewing claims now contribute to the same H0 candidate
root. H3 checks all three current viewing records under the reopened H2 root.
Windows qualification only. See H3-TEN.md for reproduction and capacity.
The signature domain and envelope are distinct from the installed five-slot ABI.

- No ten-slot production dispatch, certified payment profile or SDK release.
  No proven general solution above ten actual branches. Do not truncate.
- independent.rs rep4_qualification_pins decodes the legacy k13 envelope and
  requires one whole NOV in fees. mpc/hidden_query_joint.mpc likewise fixes
  FEE=1000000000 atoms. H3 requires 1000000 atoms for the tested transfer.
  Bind independently authenticated policy, rounding, bounds, hidden input,
  controller, nullifier and all outputs to the same statement at every seat.
  Do not let a prover choose the fee or reinterpret the old envelope.
- Still no H3 receipt, post-consumption replay test, H4 spend of change,
  three-output verifiable delivery, voucher funding or multi-machine acceptance.
  Investigate intermittent H2 stall before claiming stable qualification.

## 2026-12-16 / H3 private note wallet review after cold H2

**NO-GO.** No H3 receipt, issuance, nullifier write or transfer. The first reward can be recovered from H2 and checked locally for a proposed payment. A signed wallet review is not a proof-bearing transaction. Keep the original H3 voucher timeout open.

- Wallet native-client: verify_current_view_at checks the expected account, pinned state root, economic supply, current view record, controller and ML-DSA signature. Result is (view epoch, claim SHA-256). Thread the approved economic pin into certified_k13::prepare_recipient, and that pin and expected root into prepare_private_note_from_installed_state. No change to historical recovery or JNI. A missing or superseded record must block new receipts. Do not infer zero balance.
- The test uses the H1 founder as recipient and an explicit fresh controller-signed grant for the H0 viewing material. A signed grant alone does not provide current-view membership. H1 needs its own authenticated initial view record before this recipient is usable via the strict installed-state SDK.
- Payment proof profile: input path slots apply to the note. The independent controller check must read both entire control paths. The qualification geometry uses the existing tree-key bound for controller paths. Never resize by observed depth, select another suite or infer activation from these tests.
- Pending: bind an approved payment profile to the certified boundary, generate and independently verify a matching spend proof, authenticate the same hidden witness via MPC, persist fees, change and nullifier atomically, replay across validators and reject respend after restart. H3 must not use the retired direct transfer.

## 2026-12-16 / NUIR08 reward finality on Windows / 0cc7c7a4 and a884d233

**NO-GO.** First nonfounder reward only. The native qualification build verified the pair and two HPKE proofs and finalized enrollment on four local validator services. Same-root recovery, archive replay, cold reopen and denial at the next parent passed. See GENESIS3-TESTS.txt for exact filters and limits.

- Formal H0/H2 runtime packaging, approved pins and non-test activation remain closed. Qualification DLLs and fixture authority material do not authorize production issuance.
- H3 voucher funding via the original asset transfer timed out after H2. Replace that dependency with authorized private note consumption, independent MPC admission and atomic fee/change effects. Keep legacy transfers disabled. No claim for subsequent enrollment positions or the paid tier.
- Android protected custody, updated NOVOCHAT APK, device recovery, multi-host finality and end-to-end latency remain unqualified.

## 2026-12-16 / AOEM e71b05d1 / public recovery relation and H2 instance reconstruction

**NO-GO.** A single-output public test vector now has a real Halo2 IPA proof including both X25519 ladders, KDF, encryption, authentication and the note opening relation. The verifier checks the public vector in a fresh process. This is a test circuit, not an activated verifier. No claim of device key possession or current authorization follows from the proof alone.

H2 Execute now derives two ordered arrays of 13 field inputs from the existing signed packet after checking parent supply and treasury authority. The circuit and protocol agree on chain, genesis halves, spend epoch, atoms, owner reference, NVVK digest, note commitment and recovery digest. Current view is pinned by the authenticated record digest. This does not change the wire contract.

Still required before any write:
- Pass the actual sender ephemeral scalar and opening privately to the packaged prover for each recipient. Never serialize them into the request. Pin a reviewed circuit, parameter and VK identity for independent verification.
- Carry both recovery proofs with explicit framing and versioned limits across RPC, plan, block and archive. Two separate 49,120 B proofs plus the observed 53,578 B request would require 151,818 B even before new framing. NUIR07 cannot carry that evidence. Do not silently extend it or accept bare NVRWD001.
- Check both proofs against those same instances at admission and replay. Atomically commit the authorized writes, then require four-validator H2, cold restart, duplicate denial and holder recovery. The gate stays closed.

## 2026-12-16 / 7138004f + 64eced82 / H2 reaches Execute

**NO-GO.** H1 finalized on four local validators. The original signed enrollment is carried byte-for-byte in the qualification NUIR07 envelope with NVRWD001, both outputs, viewing credentials, signatures, treasury controller and a supply lookup hint. No activation under the existing contract. Prepare checked the real pair proof and both signatures in the qualification build. Execute authenticated the H1 receiving record, supply count, active treasury controller and latest viewing credential, then refused the missing public HPKE proof. The registration test still fails. Archive decoding checks the carrier and context only. It cannot authorize or replay a reward yet.

The batch plan rejects all caller declarations for retired keys. Its internal non-membership check rejects a conflicting ledger before handing any input to execution. Reopening A/B notes and duplicate rejection in the candidate tree do not establish H2 finality.

Next dependencies:
- AOEM e42ad5c1 verifies only the recovery KDF and AEAD subrelation. Constrain DH and encapsulation with the same X25519 scalar, authenticate the receiver and tie the plaintext to the same note and blind. Bind both deliveries and the original request before any asset admission.
- Pin a complete proof suite and verifier. Declare and stage all private effects and identity/device writes in one plan. Revalidate the same evidence on replay. Re-run four-validator H2, authenticated recovery, duplicate denial and cold restart.
- E reported that preview 180 uses the Android display component but lacks the new Rust wallet integration. Device authorization and real app payment remain open.

## 2026-12-16 / 310a20f4 / UCA treasury view authority

**NO-GO.** Supersedes the earlier H1 test prefix. The qualification H0 input now supplies a signed treasury receiving claim under the existing UCA authority, with a separately pinned expected state root. The authenticated tree stores spend epoch, view epoch and claim digest. Candidate rotation authenticates the parent, prior digest, next epoch and new claim. This does not appoint a production controller or authorize treasury spending. Production rotation transport and historical wallet recovery after rotation remain open.

H2 public review checks the current treasury claim and stages the initial user view record in the same candidate calculation. The four-validator service still submits enrollment without private allocation evidence. Prepare refuses it before publication. Carry the reward envelope, outputs and signed claims through admission, execution and replay. Require independent HPKE verification before committing the entire registration. No legacy fallback.

AOEM f1236b71 covers the constrained key schedule in tests. Proving the DH computation, authenticated ciphertext and identical note opening remains open. No H2 finality, cold restart or replay acceptance yet.

## 2026-12-16 · f64b160e · H2 父树授权和原子候选根

**NO-GO**。公开复算从相同父根读取 Supply 和国库资产控制记录。验证申请人的初始查看凭据、国库查看凭据的 ML-DSA-65 签名、控制键引用、启用状态及代次，再复算奖励声明和 Halo2 证明，复用开户写集规划器。公开路径仅返回候选结果，丢弃全部暂存写集。未接入正式提交。

H0 当前只安装创始人控制记录。H2 测试在 H1 后单独构造含测试国库控制记录的认证前缀。未新增创世权限。缺记录必须拒绝。控制代次变化后旧凭据被拒绝，同代次内多份有效签名仍需权威的最新查看凭据承诺或独立换钥序号。正式国库凭据来源、换钥历史、公开 HPKE 正确性、四验证者 H2 终局和冷重开均未验收。

Wallet SDK 对 H2 的每个输出以本次封装随机性重演原有 HPKE。相同实现的本机复算不能证明恶意发送方使用了正确密钥和明文。AOEM 当前电路仍只约束票据和密文摘要，缺少 X25519、HKDF-SHA256、ChaCha20-Poly1305 与同一开口的完整关系。不得打开生产写入。

## 2026-12-16 · H2 收款公钥与国库离线边界

Wallet SDK 的 PreparedEnrollmentReward 在发送方生成两张票据。国库提前授权查看公钥，收款时不需要国库在线、逐笔签署或提供任何私钥。发送方按 prior_count 复算金额，验证两份 ML-DSA-65 查看凭据，用各自的查看公钥加密，直接使用新生成的开口出证。接收方之后独立恢复。查看凭据不授予支出权。

**NO-GO**。调用方必须从同一认证父状态和有序执行前缀取得国库账户、有效控制键引用、启用状态及授权代次，不能以凭据本身作为信任源。换钥后旧凭据必须失效。当前测试预置国库授权，未验收正式链上换钥。仍需公开验证 HPKE 正确性、节点复核与 H2 原子终局。

## 2026-12-16 · 5fc9a140 · H2 双输出证明独立复验

**NO-GO**。AOEM 本地 main b9e1f584 与节点资格入口通过首档 49+1 NOV 的 k=13 证明。独立进程仅接收固定库、公开封装、预期声明摘要和国库授权代次。声明摘要取自本次测试，未从四验证者终局根独立导出。证明绑定密文摘要，无法证明接收人能解密且明文与票据一致。持钥恢复不能替代公开加密正确性验证。

继续保持生产拒绝。下一步补齐 HPKE 关系、随包验证参数和两份接收授权的独立验权，从认证父树和签名开户请求重建公开输入。网络传输前审查角色引用、位置和人数的关联风险。H2 登记、发行、费用、回执同根提交及四验证者终局、冷重开和防重领仍待验收。

## 2026-12-16 · a1af58cd · H2 奖励证明封装

**NO-GO**。native_economics::reward 仅提供分离式封装。NVRWD001 在本地从已签请求、认证父根、交易位置、前序人数、两个授权声明与输出重建输入。金额由 enrollment_amounts 计算。套件和精确证明长度须由验证方指定。unverified_proof 只返回未验真的字节。未改 NUIR、协议承诺、生产准入或网络。不得把包含角色引用、位置和人数的本地封装直接对外发布，仍需审查公开关联泄露。

AOEM 资格 DLL 的 h0_pair_verify_v1 使用固定 H0 份额，绑定密文摘要，未验证 HPKE 正确加密。正式 H0 和 H2 都缺相应可验证加密、独立验证器及随包参数。H2 还需两份声明验权、父树分档复算、归档复验和原子登记，不能将本地封装当作有效票据。正式支付、65536 笔合法负载、手机实测尚未验收。本轮不涉及网络线的无资产四机域。

## 2026-12-15 · main 205b613d · 隐私发行统计证明与开户容量

**NO-GO**。NVECON03 在同一认证根核对 Supply、结算游标及旧经济账本缺席，按开户分档与实际贡献发行复算总额。经济域由独立批准的有序角色推导，不接受证明自报。H1 在本机四服务资格构建通过上述检查。H2 仅在冷重开的候选树通过独立见证复算，不能视为终局。正式 H0 尚未接入。

- 客户端接口变化见 sdk/mobile/README.md。经济证明增加独立经济域参数，返回统计，不返回订阅报价、国库账户或余额。旧公开国库证明命令关闭，NVECON01/02 不作为新证明使用。节点开户准备使用 --treasury-account 与认证创始人收款位置核对 Supply。
- H2 服务测试保留钱包准备的两张期望输出，按同一终局根的承诺读取密文并由各自查看钥恢复，已移除等待公开余额的循环。V1 请求尚不能携带二者，Prepare 仍拒绝，终局后的检查、四节点冷重开、重复领奖尚未运行。只有持有者侧真实签名与候选树结果，未证明公开加密正确性。
- 容量复核。NUIR 06 41 上限为 6 + (8 + 640 + 2 × 5261) + 2 × 5261 + 160 = 21858 字节。27968 是 H0 资格证明长度，不能推定 H2 长度。严禁直接改旧上限，business/uca_registration.rs 将其计入协议承诺。
- 待交付版本化奖励封装。独立版本标识与套件，规范编码原签名请求、认证父根、位置、序号、两份有效查看授权承诺、两张输出与恢复密文、奖励证明。证明须绑定链域、所有字段与分档规则。由验证端从同一父树重算序号、角色和金额。不得传开口。待 AOEM 明确套件后冻结独立总长、分段界限、拒绝尾随字节与溢出，禁止回退旧解码。
- 同步验收点包括 sdk/mobile/src/ffi.rs、novovmctl 的 native_genesis/node_enrollment.rs、service/client/operator.rs、service/network/uca_write.rs 与 discovery/join.rs、service/rpc/registration.rs、business/uca_registration.rs、consensus/transport.rs、persistence/packet/registration.rs。需共同覆盖超长、截断、跨域、换序、并发重复、归档重放和冷启动。本轮没有改变线上开户编码或协议承诺。

## 2026-12-15 · main 18bb677d · H2 首笔奖励

**NO-GO**。本机四服务到达 H1。H2 正确签名请求已送达，在 Prepare 的 paid_enrollment::declarations 因缺少隐私发行证据拒绝，RPC 返回 RetryVerification。未进入提案，未产生 H2 终局、发布或服务重开。保留超时、共识参数和旧入口禁用。损坏收款签名用例也可能先命中缺证拒绝，不能计为节点已单独验证该签名。

- 持有者复算路径现验证 ML-DSA-65 查看凭据、初始代次、账户、链域与用户票据的 Nullifier 密钥承诺。候选树冷重开核对 49/1、累计发行 200000050、人数 1 和身份费 1。此检查不证明公开密文正确性，不授权国库支出。
- 支付与 AOEM 仍需交付绑定认证父根、开户请求、位置和序号、双方有效收款凭据、两张输出与恢复密文的奖励证明。SignedEconomicEnrollmentV1 不携带该证据。现有 h0_pair_verify_v1 仅供固定 H0 资格验证。不得传送持有者开口或拿 H0 代签 H2。
- 节点需在提案、执行与归档复验使用一致的访问声明及验证结果，统一提交登记、授权、发行、费用和回执。H2 之后的旧余额断言、代付及 MPC 尚未迁移。

## 2026-12-15 · main 509ff648 · UCA 收款凭据与 H1 终局

**NO-GO**。收款位置、ML-DSA 公钥分页、反向索引和开户请求摘要随登记进入同一认证根。访问集及 H1 候选根发生变化。创始人证明按已签账户格式选取见证。当前查询要求原生 32 字节资产账户、有效资产控制引用和正反索引一致，缺失或过期即拒绝。历史证明解码不提供在线回退。此凭据不能作为查看密钥或支出授权。

- Windows 单机四验证者带 genesis-pair-qualification 的服务用例到达 H1，独立复验两份证明、设备恢复与两张各一亿 NOV 的票据。H2 超时，整项仍失败。此结果不覆盖跨机、正式 H0 或真实用户支付。
- 支付线仍缺正式 H0 可验证加密和随包验真，正式启动 0/3、服务 0/2。H2 需将奖励证明、代付票据、独立 MPC 准入与登记写集接入同一父根，并替换 H2 后旧余额断言。原支付迁移 0/12。
- UCA 与客户端仍需验收换钥后新凭据发布、查看材料认证、隐藏归属与真机复花。禁止将过期凭据拒绝计为换钥成功。

## 2026-12-15 · main · H0 授权承诺与原生 H1 同根验收

**NO-GO**。本轮改动会改变私有资产候选 H0 根和 H1 访问键。不得把既有网络的清单或历史根替换为本轮候选。

- H0 在私有资产初始树中加入域分离的审批摘要，绑定已签清单中的创始身份、资产控制凭据、国库角色与指定首台设备。候选生成和独立树重建均包含此叶。摘要不证明 HPKE 加密正确，也不授予国库支出权。
- H1 在 V14 原生 OriginPlan 捕获同一父树，核验身份、设备、收款凭据及隐私发行状态，原子写入登记、授权、编号、一次性绑定与重放标记。累计发行保持 2 亿 NOV，费用、非创始人数和新增票据均为零。主线测试对照原生执行根与持有者复算根，覆盖错误设备、错误身份、错误审批摘要与重复绑定。RPC 预算计入手机恢复键。归档访问声明与执行共用同一函数。
- 仍缺正式 H0 可验证加密、获准的国库权限和随包验证器。原 H1 收款查询依赖 FounderReceivingRecordV1 和旧公钥页，当前私有树不生成这两项，需要将查询证明接到新承诺及有效控制记录，并独立验证历史归档兼容。不得把 H1 根一致当成已完成跨端寻址。
- 奖励开户的公开证明和代付隐藏关系的独立 MPC 准入仍未交付。未执行节点部署、签发、激活或广播。

源码 d6eca564。Windows 节点库启用 iroh-transport 与 novovm-exec/k13-uca32，专项 26/26，原组 0/15，另两项原生服务 0/2。启用 genesis-pair-qualification 复测时，专项 27/27，原组 3/15，只有 3 项启动重开通过。两组重叠，不相加。详见 GENESIS3-TESTS.txt。

## 2026-12-15 · main · UCA 开户与隐私 NOV 同根候选

**NO-GO**。现网未操作。保留原有 UCA 编号、身份及授权。没有签发、激活或广播。

- C 的 `AllocationReview::review_enrollment_at` 复用首台设备、应用授权和身份页编码。H1 绑定已有控制记录。奖励开户需提供真实区块位置，在同一父树检查身份、正反编号、资产控制和设备记录不存在，构造奖励与国库两张票据，并更新发行量和费用累计。按完整签名请求哈希保存登记证明。持有者本地校验依赖开口，不能用于公开共识准入。
- `Domain::prepare_sponsored_enrollment` 消费 `ExecutedPrivatePayments`，只为一个已验支付包和一份已签开户申请准备同根候选。检查支付父块、链域、三输出、代付人当前控制代次、开户次序和费用规则。登记、授权、票据标识、输出和零增发费用统计进入同一候选。返回类型不提供提交或单独扣款功能。尚无真实匹配样本调用此接口。不得把授权签名或公开摘要一致视作已证明隐藏付款关系。
- 支付线还需把开户原文、支付包及区块位置放在同一可复验的业务输入中。MPC 线须独立证明同一父根和交易下的付款授权、实际消费票据、国库实收、手续费与找零、金额守恒及花费标识。独立准入前不向共识发布候选。旧的仅签名登记请求不能单独扣款。
- E 端仍缺匹配的受保护授权及真实未花票据。历史签名复核没有发放新开户授权。尚未完成旧身份跨终局升级验收。启动 CI 已增加 iroh-transport，正式 H0 写集仍被拒绝。

源码 a77faddd，历史复验与 CI 构建修正 a5c898c4。专项 26 项通过，包含首轮 4 项。原 15 项仍全部失败，原 12 项及正式启动重开 3 项不得销账。见 GENESIS3-TESTS.txt。未启用 genesis-pair-qualification。

## 2026-12-15 · 4b162584 · 临时库两笔连续消费，正式准入 BLOCKED

按 GENESIS3-TESTS.txt 原编号跟踪。原 12 项在已退役入口全部拒绝。另跑 30 项专项，含先前 3 项启动重开，不能相加，也不能替换原 12 项的验收判定。

|原编号|本轮 UCA 隐私路径证据|仍缺的等价验收|
|---|---|---|
|1|完整包绑定回归和候选写集分别执行|同一包经原生证明验真后的全部效果|
|2|第二笔从重开父树捕获找零路径与控制代次，旧根竞争失败|共识执行的 nonce 持久化重放|
|3|直接代付和凭证代付签名、账户、授权、费用、截止条件|同根读取计数，绑定开户请求并原子登记和消费，拒绝二次登记|
|4|父树复读、交易原文分别验证|同一父树产生的完整签名证明包|
|5|篡改费用、输出、授权拒绝|APFL 与原始效果对照|
|6|真实 ML-DSA-65 控制签名、Rep4 算术和临时库写入|独立认证份额与支付证明同时准入|
|7|H1 设备授权与资产控制分离，重开后复花|同一包的原生捕获、执行和回执|
|8|临时库同批写入三输出与消费标识|跨批费用依赖及整数后端等价|
|9|原生预算边界和批次回归|驻留窗口完整执行|
|10|重开数据库读取控制权和认证路径|捕获后 CPU 与整数后端效果等价|
|11|隔离费用配置、国库输出恢复、已用标识拒绝|比例费边界及跨后端效果一致性|
|12|控制签名与两次授权核对|控制策略的 CPU 与整数后端根等价|

C 使用现有状态树和 payment_changes。临时 RocksDB 以同步批次保存节点、根及测试密文归档。归档不参与余额计算。失败注入发生在提交前，竞争为同进程单写者，未覆盖掉电及多节点终局。收款和费用均指向国库不同输出，第二笔只使用创始人找零。未放开国库支出。H0 证明不能替代支付证明。

A/C/D/B 仍需独立来源的认证份额、授权、同一隐藏见证和消费标识绑定。本轮 C 本机统一生成输入和审批份额，四个玩家只能佐证算术关系。E 的真机签名及 A/B/C/D/G 终局未测。下一步由 C 让同一父树上生成的两笔支付证明包经原生 verify_and_stage_bound 与独立资产准入，再把开户请求摘要、代付票据、费用及身份登记合为一次提交。正式执行继续拒绝缺失证明的请求。

## 2026-12-15 · 4a930270 · 隔离启动通过，正式创世仍 NO-GO

3 项启动重开通过。仅在 test 和 genesis-pair-qualification 同时开启时允许载入候选。两个接收方在本地解密核对，节点从公开材料重建写集，复核签名域、初始根、声明与证明后交给原存储入口。测试使用本地指定的授权摘要，不能代替正式批准、第三方 HPKE 正确性证明或国库非 M1 支出政策。正式入口继续拒绝。没有恢复旧账本。

原 12 项仍失败。下列编号按 GENESIS3-TESTS.txt 的本次清单排列。新路径只能部分覆盖原安全属性。

|编号|已在隐私路径核对|尚缺|
|---|---|---|
|1|原始证明字节和契约绑定|完整执行效果等价|
|2|父根、区块、金额授权及 Nullifier 替换拒绝|第二次真实消费后的新父状态捕获|
|3|前万奖励总额、超额拒绝|代付意图、费用票据与身份登记同根提交，重放拒绝|
|4|真实交易包的父状态绑定|可重建的签名包原始父树与真实捕获|
|5|费用上限、输出、签名替换检查|APFL 和原始提交结果对照|
|6、7|ML-DSA-65 控制权和 H0 票据恢复|MPC 准入与 CPU 原子执行|
|8|预算边界，超限拒绝|隐私批次的实际多窗口执行|
|9|同根写集及费用策略失配拒绝|整数后端等价和跨批费用依赖|
|10、12|支出授权代次及票据标识校验|CPU 与整数后端的隐私状态根等价|
|11|手续费、重放和重开后拒绝已用标识|比例费用的真实跨后端结算与重放|

C 需要从同一次钱包出证保存经认证父树、费用策略和可独立验证的原始包，接入统一隐私执行与代付。不得凭摘要构造父树或以旧执行器代替。原始测试保留，无跳过或改判。

## 2098f544 · 2026-12-14 · NO-GO

- C 已删除短地址 Android 临时开户/付款 JNI、对应 AAR 默认选择和性能入口。只接受显式选择 32 字节资产账户标识的构建，查看授权与私密支付配置拒绝 20 字节账户。历史解码仅用于读取和否定测试。未重打包或安装到 E。原生计划拒绝旧 direct 程序、回执、整段 nov-direct 状态键及旧经济叶。禁止其他业务程序写入票据或 Nullifier。历史类型、拒绝桩、归档、负载工具、旧测试仍在，不能宣称项目清除完毕。
- H0 独立验证从公开帧、独立指定的域、创始控制器、两份查看授权摘要和代次重建状态。隔离测试用本地签名凭据生成核对值，正式来源尚未授权。两张票据各 10^17 原子单位。钱包验证签名和本地查看材料，篡改密文并重新绑定承诺仍被收款端拒绝。公开证明未验证 HPKE 密钥协商、密钥派生和认证加密关系，独立审核人无法据此保证收款者一定能解密。
- 国库使用同一种 UCA 资产账户。现有关系不提供受认证的非 M1 去向，故拒绝所有国库输入。SDK、出证前检查及独立见证复核同时校验每个输入和实际费用票据。尚无合法定向拨付正例。待批准非 M1 接收条件、用途、限制继承与控制主体，再把约束绑定到 Halo2 及四方独立验算。客户端拦截不构成共识保障。
- 原 25 项中 4 个计划用例改验两笔采用 32 字节资产账户标识的交易包的结构和父根约束，6 个配置用例改验 UCA 候选、签名及清单。65 个控制器签名不表示 65 次发行。未恢复旧余额结算，不把替代用例当成实际支付通过。
- 历史基线 2098f544 有 11 项旧批次/授权算子执行、1 项代付和 3 项启动重开失败。下一步从隔离 Wallet 的同一次出证保留可重建的公开父树与费用策略，并将签名包和复花包绑定到原生验签验真、MPC 和原子写集，不能从已有包的根散列逆造父树。代付须将签署的开户意图与真实费票据消费同根提交。启动复验需要 iroh-transport 和全隐私初始化入口，旧 compile_for_version 继续拒绝签发。
- E 负责真实受保护签名及恢复，A/B/C/D 负责独立 MPC，A/B/C/D/G 尚无本轮支付终局证据。未部署、签发、激活或广播。

# 第三次创世联合阻塞清单 · 2026-12-14

状态为不具备正式创世条件。C 统一集成，A、D、E 与 UCA 开发已回传，B/G 由网络线汇总。远端 main 核对点 daf0bc27，主线报告 c77f1695，隔离分支 001a50aa 已通过 54b16788 合入上述主线。下表各项均未放行。无正式签署、发行或启动授权。

## 当前候选 7c06dbd7 · 40f183e8 · AOEM bced3b0d · NO-GO

本节取代下方各阶段对旧余额兼容执行和国库实验支出的描述。单一 UCA 身份体系、同型资产账户（标识为 32 字节）、唯一隐私 NOV 支付。M1 是流通统计口径。国库持有不入 M1，禁止直接进入流通，只能按批准规则定向拨付非 M1 渠道。未批准渠道和授权主体，当前全部拒绝国库输入。没有测试钥特例。创始人 H1 绑定不会重复铸币。国库仍只有指定的 UCA 资产账户地址，缺正式身份授权绑定。

- C 已删除直接余额创世构造、开户奖励与代扣、旧经济状态初始化、批量余额结算、旧计划白名单、RPC 余额队列与直接交易入池逻辑。旧接口拒绝，未以新格式重放。旧启动接口也会拒绝，不能部署或用于重开历史节点。尚存历史类型、旧交易准备和读证代码、测试夹具、负载工具及其他工程调用者，尚未清理整个项目。未修改现役或历史库。
- AOEM 复用 Halo2、SHA-256、assign_note 验证两项固定 10^17 原子单位及其接收条件。独立进程只传公开材料。公开摘要须由验证者从已批准材料独立核对，不能让提案自己指定合法归属。声明和根进入 transcript，根重建仍在节点独立完成。此证明不核准创世，不证明控制器对查看凭证的签名，不证明 HPKE 加密正确性。测试中两张实际钱包密文均能解密，不能推广到不受信任的生成者。
- 钱包、出证前和独立关系预审拒绝已认证费用策略的国库作为流通输入。尚需在隐藏关系和独立 MPC 准入中强制同一限制，不能只相信客户端或调用者提供的国库地址。C 下一步须在原生候选执行接入独立授权的接收条件及可验证加密，替换已拒绝的旧启动流程。C/E 设备、A/B/C/D MPC、五机终局及重启防双花仍未通过。
- 原节点专项 115/140，25 失败均触及已撤下的行为，保留失败清单。不得恢复旧账本以通过测试。需改用真实隐私输入重建原验收覆盖。

## Phase 3 · 7514f1b9 · NO-GO · 0/10

- C 已在 AllocationReview 增加 H1 后两张 H0 输入的本地控制权预审。只接受 32 字节原生资产账户标识，逐张核对初始承诺、当前控制器、签名查看凭证、Nullifier 密钥承诺、票据成员和未消费状态。复用 Parent::review_statement、ML-DSA-65 私密意图签名和临时公钥签名。测试使用临时密钥及示例费用，不批准经济参数。仅预审对象记录已核验的 Nullifier，不写资产状态，不产生准入凭据，跨实例和重启防重放仍依赖原子消费。
- 国库未开放。TreasurySpend（novovm-consensus/src/types.rs）是治理行动，H1 设备授权和账户匹配都不能替代支出签名。实验控制器仅 cfg(test) 可指定，非测试构建拒绝国库支出。待批准事项为控制主体与密钥来源、阈值与签署范围、治理批准和支出执行的关系、授权有效期与撤销换钥、灾备恢复与独立查看审计。MPC 和验证者无默认权限。
- 第三方发行证明 BLOCKED。private_nov.rs 的 PrivateNovNoteOpeningV2::output 使用含秘密盲化值的 SHA-256 承诺，单看承诺不能检查分配金额。现有支付关系要求消费输入，不能核验零输入发行。verify_initial_root 仍依赖本地已检查的开口。签名查看凭证绑定账户和 Nullifier 密钥承诺，未证明密文确实可由该查看钥解密。现有联合测试在钱包端实际解密，不能代替公开可验证加密。
- 下一项先由 C 与 AOEM 核对零输入发行关系及其验真入口，公开输入需约束链域、清单、原生资产、两笔各一亿、控制条件承诺、密文摘要与重建根。缺少对应证明和获准国库控制策略时拒绝正式准入。不得向公开接口发送本地 Request、票据开口或控制签名材料。尚无公开发行证据包或日志泄漏全链路验收。
- C/E 受保护设备签名，A/B/C/D 同见证 MPC，C 原子支付与重启防双花、A/B/C/D/G 终局均 BLOCKED。本轮没有签发、安装、激活或广播。

## Phase 2 · 3c730fe9 · NO-GO

本节更新后文第一阶段记录。C 在隔离进程复用既有 V14 传输钥约束和初始化 v2 签名格式，未指定新域或激活协议。Wallet SDK 仅为节点测试依赖。未签署正式创世。

- H0 从空根构造两张原生 32 字节账户票据，按每 NOV 十亿原子单位复核各一亿 NOV。第二条本地路径从原始输出、控制器及固定金额重建供应、来源、密文页、状态节点、根与声明，未调用构造规划器。共享协议编码、树算法及本地开口检查，尚缺不持有开口的第三方发行证明及可验证加密。历史审批不授权新版发行。
- H1 的 review_enrollment 新增显式区块时间参数。验证身份、指定传输设备和既有收款钥后，同一写集加入 UCA 身份、原生设备授权、绑定标记及供应。无新输出、收入或奖励排名。旧分页尾页必须为空，禁止实际删除。重复、错误设备及错误身份被拒绝。重开隔离 RocksDB 后按 UCA 规则复查授权并用两个独立查看钥解密 H0，错钥拒绝。
- C 复跑协议 133 通过，节点 140 通过（112 原项、27 补测、1 新联合用例）。原 28 项逐项环境与归属见 GENESIS3-TESTS.txt。CUDA 签名样本仍缺。测试只使用临时测试钥。落盘是候选树批写和重开，不含终局或生产提交。
- BLOCKED：国库仅有测试查看凭据，未取得独立认证的正式国库控制策略。H1 尚缺正式编号、隐藏关联证明与终局回执。C 下一步核对国库控制授权和双方密文归属的独立验证输入，未获批准前不接生产。E 负责受保护恢复，A/B/C/D 负责 MPC，A/B/C/D/G 负责新域终局。支付、找零、复花与双花终局仍未验收。

## P0 责任与关闭证据

|编号|负责人|已有证据|仍须提交的验收证据|
|---|---|---|---|
|U1|C 身份与资产、E 手机|已有身份和首次开户入口，E 交付 To-C/uca32-wallet-40ca432c|同一 UID 复用已有 UCA，验证新域设备授权和撤销。首次开户将身份、默认账户、隐私奖励和回执原子提交，跨入口并发幂等，失败不留部分状态|
|U2|C UCA 与 Wallet、E|数字定位及查看材料接口，独立开户仅有研究证据|原生第二、第三账户双签开户和终局位置、隐藏归属、最新公钥、换钥后旧钥拒付与新钥持有连续，重组回滚|
|P1|C 支付与 E|手机离线签名与出证。AOEM 4c4525ad，PKL110 6.967→6.932 秒，4 对仅 2 对更快，峰值 194636 KiB|获准同域父根、合法发行记录、恢复密文、成员路径、有效查看凭证和受保护资产钥，在 NOVOCHAT 完成真实 32 字节三输出支付与独立验真|
|P2|C MPC、A/B/C/D|c43df62a，mpc/C12-C13-SESSION.md，38 轮，后续有效输入最慢席中位 5.8772 秒，零签发|原生认证通道、同隐藏见证、独立授权与资产真实性、守恒及消费标识派生，强制 Halo2 误放行仍拒绝非法交易，真实恶意节点和断链恢复|
|P3|C 支付、链核心|8bec4652 排查封存包，同一支付效果反复出证不能计多笔|原生同根提交 Nullifier、输出、回执，独立节点验终局，收款找零与复花，重启拒绝双花，整笔支付 ≤3 秒。手机出证 ≤1 秒为研究目标|
|G1|C 创世与经济|private_economy.rs 已有预演，历史域仍可写余额，隔离分支新增程序、创世和写集检查，详见下节|逐项退出下列旧路径，拒绝旧入口及双来源，独立核对 H0/H1、奖励、代付、国库、服务和贡献的供应变化|
|G2|C 协议及用户决策|native_economics/contribution/content.rs 和 CONTENT-REWARDS.md，协议测试 133 项通过|签定规则前保持未核准类别关闭。把已批准规则摘要和参数承诺接入创世清单、节点复算及不可绕过的贡献认证。无有效证明不得计发|
|G3|UCA 开发主责链和网络，C 统筹 A/B/C/D/G|B/C 网络候选 D:/Temp/NOVONET-36/sha37.txt，旧 H17 只作通信证据，G 历史设备已撤销|独立新域身份和信任锚、G 新授权、统一多平台制品与参数摘要、开机发现、五机连续终局、单机退出与重启恢复、独立回执及终局 TPS。冻结验收清单后才可部署合格版本|

## G1 旧资产执行排查 · 部分完成，正式发布仍阻塞

路径相对 crates/novovm-node/src/native_pipeline。远端 daf0bc27 与本地 001a50aa 的共同祖先为 0a0f08d3，合并前各自独有 12 和 127 笔提交。仅合入 research/nov-unified-sdk。下列位置按函数核对，行号随分支而变。

|入口|本次核对和限制|仍需关闭的条件|
|---|---|---|
|service/config.rs 的 GenesisConfig::prepare 与 service/config/uca_genesis.rs 的 compile_for_version|通用分配、UCA 分配与未出资账户零值均走旧程序。两个构造器只允许已知历史协议承诺。以后通用配置接受新协议也不会自动打开旧写入|新域还没有批准的协议承诺、隐私 H0 构造器及签署清单。不得把初始化格式 v3 当作第三次创世|
|business/uca_registration/origin_batch.rs 与 paid_enrollment.rs|H1 读取旧经济状态。后续登记经 LedgerOverlay::stage 给国库和收款账户记账，debit_sponsor 扣代付人，changes 合入整批。已在声明、暂存、代付前要求历史经济开户配置|新域身份与默认账户、奖励、国库、回执同根提交。奖励耗尽后的代付须有真实隐私消费授权|
|business/nov_transfer_batch/execution.rs 与 uca_effects.rs|直接转账、费用结算和账户变更最终经 input.stage 写入。保留历史程序，新增批计划程序、版本和回执检查，未识别程序不得申请旧余额或旧经济账本键|实际新域共识和历史回放必须绑定经认证的域及程序，不能由请求人指定旧程序|
|execution/plan.rs 与 business/nov_privacy/note_state.rs|隐私支付程序及回执必须成对。只接受同链同创世的票据与 Nullifier 键，禁止删除。暂存检查数量、摘要与消费标志形状。密码学验真和父状态空值检查仍由原验证器执行|不能把结构测试当作证明通过或终局消费|
|business/nov_privacy/private_economy.rs|创世、H1、奖励及贡献日结预演共用写集检查。拒绝含旧经济账本的父根、旧余额和旧经济账本的写入或删除|未扫描整棵树证明不存在任意历史孤立余额叶。须从可信空根及每次受控转换归纳保证，不得从旧域导入|
|business/uca_spend_state.rs、service/rpc.rs、service/network/discovery/join/chain_sync/uca_first_enrollment.rs、persistence/packet/uca.rs|余额读取、授权预算、国库或代付证明、可写键检查仍服务历史规则。旧余额、旧证明不能恢复隐私票据。测试和负载工具也有独立初始化数据|历史回放与新域发布制品隔离。H17 仅通信，不可用作支付验收|

第一阶段后续计划（进展见 Phase 2）由 C 先把现有 AllocationReview::start 的授权分配与同根私有输出接入独立的创世候选构造和复算，验证两个账户的恢复材料、供应与零旧余额写入。缺少已批准的新域承诺和授权资料时拒绝导出正式创世。不得以预演生成真实资金。

## 本次回归证据

2026-12-14，Windows，隔离分支合并点 54b16788。共享构建缓存 D:/WEB3_AI/SUPERVM/target/runtime-rebuild。协议使用 daily-rust.ps1 test novovm-protocol。节点定向运行 lib，关闭测试调试符号，保留断言和溢出检查。首次扩大测试发现历史错误文本不兼容，恢复 protocol pin mismatch 后重跑通过。

- 协议 133 通过。节点选定范围 112 通过、0 失败、28 忽略、1750 未选。忽略项包括依赖指定 AOEM、签名样本和 GPU 的测试，不计为通过。筛选命令和逐项结果见 GENESIS3-TESTS.txt。
- 正例限于状态预演、历史批计划结构、私有键暂存及同根恢复检查。负例覆盖未知创世协议、跨域键、旧余额混写、删除、残缺写集、错误消费标志、旧经济账本污染父根。已验证同批重复标识拒绝、RocksDB 重开后拒绝已花标识。权限失败无部分暂存的测试没有覆盖共识提交中断。
- BLOCKED：真实授权票据付款与费用守恒、同一授权不同票据、两笔竞争消费仅一笔终局、提交故障注入、合法收款找零再消费、重启后的完整交易重放、独立 MPC 授权与证明篡改联验。欠获准新域、首张认证发行归档、设备授权和原生终局输入。此处不使用离线向量代签。

## 已确认的经济边界

H0 创始人、国库各 1 亿，创始人无额外锁仓。H1 仅绑定，零发行。非创始开户按 100×50 + 400×22 + 4500×12 + 5000×2 毛发行 77800，用户 67800，国库 10000。之后代付零发行。服务费入库和普通支付不增发。国库不入 M1。贡献基准为 1000 台等效设备，90 天为标定目标，不保证收益。创世参考价 1 美元，次月参考价为上月认证成本除以同期实际贡献铸币，排除创世和开户。无有效成本或零实铸时不产生新价。市场价独立，预言机无铸币权。

## 待确认参数，禁止代填

1. 年度财政方案 A 或 B，5% 指百分点、相对调整、M1 补充还是独立上限，年度硬上限、开户预留及分发是否扩大全年额度。
2. 首年基准产出、等效设备时长、指数及逐年反推规则，零预算、规模等于基准、负增长、指数越界和缩放例外。
3. 日额度按曲线还是按预算时间分配，累计释放、结转、最小单位余数平局与抗拆分规则。
4. 计算标准任务及费率、存储字节秒费率、分发净字节费率、精度、质量与分工系数、闲置可用和业务重叠、独立取回与真实交付验真、跨类去重和激活门槛。
5. 认证成本样本、区域与机房成本分摊、预言机独立来源数量、聚合规则、异常阈值、有效期与价格失效处理。
6. 新链签名域、独立五机身份、创世清单与授权签署安排。另列 MPC 动态组、恶意阈值与会话失效策略，实验四席不自动成为生产委员会。

Checkpoint profile supersedes phone-side per-income merging as a candidate.
See delivery/CHECKPOINT.md. BLOCKED on general amount and debit restoration,
private routing beyond the public cohort, trusted consensus pin, UCA signing,
native concurrent commit and sub-second device proving. No payment activation.

Income operator AOEM bf5eccdc and NVICPF01 pending integration. NO-GO.
The amount decoder passed selected full-width values. Hidden routing, proof
of the same authorized amount and recovery, current certified checkpoint
on a live validator set and atomic durable payment execution are missing.
The old three-slot proof cannot authenticate this profile. See delivery/INCOME.md.

Cold preparation is the primary device gate. Fixed Pay pinned setup still
1266-1281 ms, above 200 ms. No Paillier equality proof or full cold app payment.
Never combine distinct profiles into a payment time. See delivery/COLD-PAY.md.

Paillier equality candidate measured in delivery/LINKED.md. NO-GO.
Pinned process cold 1.184 / 1.228 s, hot 1.188 s, before app and authorization.
Review the composite proof, key validation, private routing, authenticated
income spending, UCA signing, fee policy and persistent serial enforcement
before considering admission. The debit fixture does not authorize issuance.

Linked v2 qualification (delivery/LINKED-V2.md): nonzero cumulative income, fee clamp and test ML-DSA-65 framing passed. NO-GO. Still need finalized checkpoint and grant pinning, protected signing, private routing, review, atomic execution, AAR and app qualification. Packed cold >1s.

## Wallet SDK and E handoff, 2026-12-18

See [WALLET-JNI](delivery/WALLET-JNI.md). The SDK Android qualification
companion produces unsigned linked frames only. Native head-income inclusion
does not certify the route owner or bind the 16-leaf qualification directory.
Require a consensus-authenticated directory and routing policy, protected
spend authorization and a single AOEM debit/credit/fee/serial transition
before enabling submission. No new asset or second balance path. E device
acceptance is pending. No network settlement evidence. NO-GO.

## 2026-12-18 Wallet SDK and paired income staging (NO-GO)

Native-client UCA directory and head preflight compiled. A real certified
payer income record and current modulus policy for each role, including
the treasury, are still required. Same-epoch route selection and hidden
membership remain open. The Android circuit still uses the qualification
directory. No conversion of H2 notes into an independent account balance.
AOEM paired income staging shares one serial across recipient and fee.
The production executor still needs the verified debit transition, protected
signature bound to the complete proof and policy, both credits and receipt
under one parent. No public RPC for unverified credits. No signed device
payment, durable double-spend test, second spend or finalized latency yet.
See delivery/WALLET-JNI.md for E handoff.

## 2026-12-18 Native directory membership / NO-GO

Wallet payment_membership obtains the current controller length and page
paths locally at the certified income position. AOEM ae1df01a proves the
active controller record privately. A separate proof of membership bound
to a payment digest is insufficient. A prover could select an unrelated
active controller without proving spend control. Do not sign these frames.

The next required relation must tie the authorized controller, prior
debit commitment, serial, new commitment and certified income to the same
private account. The qualification Poseidon root cannot replace the
native Patricia root. The 12-slot benchmark is not an activated profile.
No live payer income checkpoint or account debit record was used. The
paired credit staging helper still needs an authenticated transition and
one AOEM commit with debit and receipt. Actual receipt, subsequent spend
and restart replay are blocked. No MPC, ticket or balance fallback.

2026-12-18 NO-GO. Linked qualification replaces the 16-leaf witness. Production certified reader requires NVPD0003, but no consensus publisher, protected grant binding, private routing or live atomic settlement is qualified. PKL110 500 ms and final receipt within 3 s unverified. See delivery/PROJECTION-V3.md.

2026-12-18 NO-GO. Consecutive qualification spends do not grant consensus admission. Hidden slot-to-debit binding, private routing, live projection writes, protected owner, finalized restart and end-to-end timing are still pending. See delivery/LINKED-CONTINUITY.md.

2026-12-19 NO-GO. Linked v4 binds local debit slot and grant, but does not hide the update from the execution owner or provide live controller certification, finalized writes, NOVOCHAT protected authorization or node restart evidence. See delivery/LINKED-TARGET-V4.md.
