# NOV 隐私支付生产复用清单

2026-12-20，按 King 的 P0 指令执行。核查基线为 SUPERVM `5d14ed57`、[AOEM 9ae7b95a](https://github.com/AOEM-Core/AOEM/tree/9ae7b95a) 和 [NOVOCHAT 6ff77ac](https://github.com/XujueKing/NOVOCHAT/tree/6ff77ac)。以下历史成绩均来自可定位的源码和原始记录，本轮没有重发历史交易。Genesis III 保持 **NO-GO**。

**结论**　优先恢复现有钱包、验真、状态写入和共识接线。没有找到可把现有 H2 的 49 NOV 直接交给 Classic 消费、同时满足现行隐私和抗量子要求的完整版本。Classic 钱包适配在 12 月 3 日已退役，早于 PSR。停止 PSR、十槽和独立交付证明的科研扩展，保存历史成果。禁止恢复直接分配、明文转账、V3 入池或并行资产账本。

## 哪些历史能力可以复用

| 层次 | 源码及验收证据 | 恢复边界 |
| --- | --- | --- |
| 统一语义 | [六月 AOEM SDK](https://github.com/AOEM-Core/AOEM/blob/340ce023/sdk/compute-native/docs/confidential-transfer-v1.md)、[779a9638](https://github.com/novovm/supervm/commit/779a9638)、[8643ad53](https://github.com/novovm/supervm/commit/8643ad53) | 保留 `confidential_transfer_v1`。六月 hosted 构造器内部创建环和密钥，进程接纳缓存不代表独立验真。十二月 Classic 和 V10 使用不同的执行入口。两笔架构提交只改文档。 |
| 真实 Classic 密码学 | [AOEM 38f602ec](https://github.com/AOEM-Core/AOEM/commit/38f602ec)、[钱包测试](https://github.com/AOEM-Core/AOEM/blob/9ae7b95a/crates/optional/zk-privacy/src/classic_privacy/tests.rs#L1073)、[SUPERVM 的 10 月验收](../NOVOVM_PRODUCTION_READINESS_TRACKER.md#L15056) | 已有 CLSAG、Bulletproofs+、金额承诺、Key Image、找零、扫描恢复及收款人再次花费。测试从夹具资金和环开始，100 分给收款人 60、费 7 及找零，收款人再付 30、费 5、找零 25。不能认作真实 H2 或节点终局。 |
| 算力与独立验真 | AOEM [5b96c20c](https://github.com/AOEM-Core/AOEM/commit/5b96c20c)、[68a454eb](https://github.com/AOEM-Core/AOEM/commit/68a454eb)、[97eaae38](https://github.com/AOEM-Core/AOEM/commit/97eaae38)、[693bfffa](https://github.com/AOEM-Core/AOEM/commit/693bfffa)，SUPERVM [8f8b1161](https://github.com/novovm/supervm/commit/8f8b1161) | 复用 GPU MSM、公共基驻留、CLSAG 批验及 [AOEM FFI](https://github.com/AOEM-Core/AOEM/blob/9ae7b95a/crates/ffi/aoem-ffi/src/wire_dispatch.rs#L176)。Classic 宿主验证、封费验证及私密票据证明各有明确适用域。 |
| 现有状态执行 | [SpendPlan、CapturedSpends、VerifiedSpends](../../crates/novovm-node/src/native_pipeline/business/nov_privacy.rs)、[独立归档](../../crates/novovm-node/src/native_pipeline/persistence/packet/confidential.rs) | Classic 可从父状态解析环，拒绝批内重复与已花 Key Image，核验后暂存输出、游标和已花记录。封费路径 [明确不产生投票候选](../../crates/novovm-node/src/native_pipeline/business/nov_privacy/sealed_fee.rs#L119)。归档原子写与共识终局分开验收。 |
| UCA 与加密恢复 | [H0 至 H2 实测](../../research/uca-account-payment/H3-PINNED-REVIEW.md)、[Wallet SDK 资产恢复](../../sdk/mobile/packages/wallet/src/native/funding.rs)、[ef860471](https://github.com/novovm/supervm/commit/ef860471)、[ed25110e](https://github.com/novovm/supervm/commit/ed25110e) | 复用身份、管理钥和查看授权、认证父头、恢复密文、未花校验。H2 为同机四服务隔离记录。另有离线收款再支付记录，计划测试没有验证共识准入。 |
| 原生准入和回放 | [177a10d5](https://github.com/novovm/supervm/commit/177a10d5)、[a041a465](https://github.com/novovm/supervm/blob/a041a465/crates/novovm-node/src/native_pipeline/service/rpc/private_payment.rs)、[11035c38](https://github.com/novovm/supervm/blob/11035c38/proofs/private-payment/qualification-b2-pasta-fri/pasta-fri-pq-recovery.md) | 历史非主线有认证父头、预算、去重、入队及提案衔接。另有原子落盘、冷开拒重和花费找零记录。后者第二笔来自原付款人，未证明 B 收款后支付 C。仅复用控制流，不带回公开授权、旧调度或研究套件。 |
| 手机与回执 | [正式支付模块](https://github.com/XujueKing/NOVOCHAT/blob/6ff77ac/crates/chat-core/src/wallet_private_payment.rs)、[回执保护](https://github.com/XujueKing/NOVOCHAT/blob/6ff77ac/crates/chat-core/src/wallet_access.rs)、[正式页面](https://github.com/XujueKing/NOVOCHAT/blob/6ff77ac/apps/mobile/lib/src/pages.dart#L1729) | 远端 Cargo 固定 SUPERVM `f42e1dd4`。复用选定账户、找零、受保护签名回调、单笔未决保护和原子记录。该支付模块限离线，正式页面仍只做就绪检查。旧 QA 签名不能代替正式受保护双签、提交及重启后终局。 |

## 为什么不能把旧入口改名上线

1. **资产与精度。** [Classic](https://github.com/AOEM-Core/AOEM/blob/9ae7b95a/crates/optional/zk-privacy/src/classic_privacy/mod.rs#L62) 每输入要求 16 个认证历史环成员、曲线公钥和金额承诺，金额为 u64。[现有 H2 输出](../../crates/novovm-protocol/src/private_nov.rs#L149) 使用票据承诺和恢复密文摘要，金额为 u128。该次 H0/H2 合计四个输出也达不到环宽。禁止填环、截断、重发、换域或将同一余额登记两次。
2. **授权与费。** [AOEM 封费响应](https://github.com/AOEM-Core/AOEM/blob/9ae7b95a/crates/ffi/aoem-ffi/src/classic_privacy_wire/sealed.rs#L270) 明确排除账本授权、历史双花检查、费用角色认证、状态写入和抗量子保证。历史三种付款角色加找零与现有收款、找零、国库费的角色不同。不能仅靠 ML-DSA 外签声明整笔抗量子。需沿用当前 UCA 权限、撤销、独立查看权、离线可恢复性、隐藏关联和认证费用规则。
3. **真实退役顺序。** [dd07133f 的钱包](https://github.com/novovm/supervm/blob/dd07133f/crates/aoem-bindings/src/classic_privacy/wallet.rs) 已含自动找零，实际输入和认证环由调用方提供。[574fa560](https://github.com/novovm/supervm/commit/574fa560) 及 [AOEM ced69abb](https://github.com/AOEM-Core/AOEM/commit/ced69abb) 移除了 Classic 钱包签名适配和旧所有权证明。另一条钱包证明路径在 [0e6e4300](https://github.com/novovm/supervm/commit/0e6e4300) 和 [AOEM a82746cb](https://github.com/AOEM-Core/AOEM/commit/a82746cb) 退役。保留验证器不代表能出证。继续保留 `7c06dbd7`、`7f2a8256` 和 NOVOCHAT `c6682d5` 的退役限制。
4. **共识与回执。** [支付版本](../../crates/novovm-node/src/native_pipeline/consensus/business_activation.rs#L39) V10 不能接在现有 V12 至 V14 之后。常驻入口未放行。通用 [receipt_finality](../../crates/novovm-node/src/native_pipeline/consensus/statement/receipt_finality.rs#L242) 只接受已有两种回执编码。私密付款要复用[认证支付归档](../../crates/novovm-node/src/native_pipeline/service/network/discovery/join/chain_sync/nov_recipient/payment_archive.rs)及原执行回放，不能将传输确认、交易摘要或未验证的收据当成到账。

## 历史决策和避免重复研发的范围

- 10 月 1 日 [74f0fe7c](https://github.com/novovm/supervm/commit/74f0fe7c) 记录优先完成经典路线和保留抗量子边界。12 月 5 日 [c13b4fd2](https://github.com/novovm/supervm/commit/c13b4fd2) 增加 V10 证明与费用替换负例记录，不能据此认定 Classic 已接通 UCA。
- 12 月 9 日 AOEM `8c6db113` 比较缩减控制与委托检查的 K13。12 月 12 日 `06398b93`、`db54a488` 接 SDK。12 月 16 日 `0ca1ae54` 用十槽适配更深的 H2 路径，`edbacfa2` 接独立交付证明，用于防止错误交付。现行必要条件是授权有效、付款与密文一致、收款人离线可恢复。十槽和三份独立证明只是当时用户要求验证的实现，未获生产激活批准。
- 12 月 19 日 `c412a5b7` 落库 PSR 记录。起因是用户要求次线性隐藏归约及累计余额恢复。按最新指令完全停研。保留 UCA 一个余额、底层加密票据与自动找零。
- 不重写签名、范围证明、环验真、GPU 算子、密钥保管、认证树、原子归档或传播层。已有流程覆盖的功能直接复用。没有现成等价安全关系时，先报告缺口、代价和收益，取得 King 批准后再决定，不自行设计替代协议。

## 同口径性能和最短交付顺序

[6616cd79 的 FULLMAX 原始记录](../../artifacts/audit/nov-payment-authorization-review/classic-auto-fullmax.json) 使用 AOEM `10bac9c1`，单输入、16 环成员、三付款角色及找零。单位为毫秒，每种后端各一次首次调用及一次保留上下文。往返含独立进程验真，保留既有驱动缓存，不含共识、手机或 H2 资产。

| 后端 | 首次构造签名出证 | 热态构造签名出证 | 首次本地往返 | 热态本地往返 |
| --- | ---: | ---: | ---: | ---: |
| CPU | 205.656 | 191.377 | 446.538 | 357.660 |
| CUDA | 785.212 | 508.861 | 1352.415 | 883.806 |
| Vulkan | 1717.393 | 1257.169 | 2580.267 | 2054.252 |

另一组 [AOEM 1b1d1a24 记录](NOV-PRIVATE-PAYMENT-ARCHITECTURE.md#L214) 的 516.469 ms 是热态构造签名出证，867.224 ms 包含独立验真。81.422 秒的交付实验不作为产品基线。

1. 先复用原有 AOEM 运行库和树更新入口，保留验真失败即停止、认证父状态、费和防重检查。只接入现存路径，禁止旁路写账。
2. 先确认一个已经批准且能消费真实 H2 的完整后端。现有记录没有这样的版本。未证实前，停在签名和发送之前。不能将不同套件的测试拼接为整笔成功。
3. 在同一隔离资产域复用原生准入、共识和原子提交。用已认证的 49 NOV 完成 A→B 1 NOV、B→C 0.5 NOV，核对国库、找零、四物理节点终局、冷重启原交易与同一输入再次花费均拒绝。未知回执不重发。
4. E 端在同一版本接正式页面和受保护签名，验证重启后原审核交易的终局。桌面及普通手机分别以完整出证低于 1 秒为目标，分报冷、热和最终到账时间。未达标前不发布。

## 12 月 20 日接线复测

[Classic 暂存](../../crates/novovm-node/src/native_pipeline/business/nov_privacy.rs#L531)沿用验真时的 AOEM 实例计算状态树、回执批次和执行声明摘要，运行库报错即返回。Windows 使用预先核对 SHA-256 为 `1B764A36C1F782425237D40446D4EA827F56A66FB341B870855D84C15ACDCE50` 的 AOEM 测试库，验证同一组写入的树节点、状态根及两项摘要与原编码一致。这个测试从已给定的写入数据开始，不代表真实签名交易通过验真。

`novovm-node` 启用 `iroh-transport,genesis-pair-qualification`，选跑 Classic、封费、比例费用和认证支付归档四组测试。13 项通过，0 项失败。另 1 项既有 CUDA 签名交易测试缺固定运行库和公开签名样本，未执行。未改变共识激活规则。

## UCA V2 联调参数与首次支付条件

[金额费率配置](../../crates/novovm-node/src/native_pipeline/business/direct_nov_fee/uca-v2-amount-fee.json) 只对应现有 DirectNovFeePolicy.amount_fee_v3 字段。不能直接用作创世清单或激活批准。读取时应使用完整父状态政策，并核对其效果承诺。Classic 封费复验从已解析政策导出参数，拒绝缺比例费、暂停结算、预算不守恒或最低费超出后端金额宽度。该配置没有改变已签署链域。

按 [UCA V2](../NOVOVM_UCA_V2.md) 和 [经济规则](../../crates/novovm-protocol/src/native_economics.rs)，每 NOV 为十亿最小单位。以下为核账预期，未发生支付。

| 阶段 | 应核对的增减 |
| --- | --- |
| H0 | 创始人与国库各 1 亿，初始共 2 亿。 |
| H1 | 绑定创始人，不重复发行，不扣身份费。 |
| 首位普通用户 | 现行奖励新增 50，用户 49，国库 1。其他开户另计。 |
| A 支付 B 1 | A 减 1.002，B 增 1，手续费 0.002。 |
| B 使用这笔收入支付 C 0.5 | B 减 0.502，C 增 0.5，手续费 0.002。 |

同一 49 NOV 来源的两笔付款后应有 47.998 + 0.498 + 0.5 + 0.004 = 49。服务和网络各占手续费预算的 90% 和 10%，不再次加到账面发行量。若 B、C 另有开户奖励，应核对其增量。

经济域 V14 对应的 V15 是私密票据审核及回放版本，不是 Classic 的共识准入许可。V10 历史回放也不能用作该域的投票规则。不得在首次开户前把两种状态表示当作同一可花费输入。

- [现行发行](../../crates/novovm-node/src/native_pipeline/business/nov_privacy/private_economy.rs) 写入票据承诺所定位的恢复摘要、来源与密文。其认证结果不包含 Classic 的有序公钥与金额承诺记录。
- [Classic 父状态读取](../../crates/novovm-node/src/native_pipeline/business/nov_privacy.rs) 要求每输入 16 个不同且严格递增的认证输出位置。即使格式已统一，双输出创世加一次双输出普通开户也只有 4 个。不得用重复位置、测试资金或降低环宽补足。
- [双签验真](../../crates/novovm-node/src/native_pipeline/business/nov_privacy/custody.rs) 验证第二签绑定的交易、来源、费率与首签摘要。尚无独立证据证明该摘要来自实际花费成员的有效 UCA 控制者。仅有第二签时不得进入投票或原子提交。

### First enrollment source recovery on the retained isolated H2

The node now uses the same pre-root transcript for first reward staging and
read-only recovery. The latter reconstructs the enrollment intent digest,
controller, supply split, ordered commitments and ciphertext digests. It checks
the recipient slot against the source binding, slot seal and recovery data
under the supplied root. The packet is a lookup hint. This does not certify
its proof or signature bytes, issue assets, or enable a new consensus rule.
Wallet SDK native::funding::recover_enrollment_reward requires the installed
certified local authority, its viewing credential, the protocol amount and an
unspent membership path at that head. It returns inventory only.

Windows qualification used iroh-transport and genesis-pair-qualification,
test executable SHA256
02055E577F3CAC5486E89690D22BED324EBB3400A4B2DFC54AFE0A6D00F3030E.
Using the protected wallet and retained log pinned in H3-PINNED-REVIEW.md,
restore_isolated_h2_wallet recovered 49,000,000,000 atoms in a fresh process.
check_isolated_h2_spend_paths loaded the original enrollment from all four
read-only stores at DB97EAC7...C6552603. All four matched the recipient
source, active controller epoch 1 and unspent path depth 7. Substituting the
treasury or mutating the economic pin failed. Candidate enumeration is confined
to this detached test. A wallet must supply the packet directly.

13 private economy tests, 10 privacy/fee tests and actual_classic_dual_custody
passed. One ignored privacy test was outside this run. SDK native-client
compiled. The new SDK entry was not exercised on Android. These stores came
from one host. This does not establish Classic ring ownership, a payment,
or new four-machine finality. No old root is migrated.

### Wallet SDK inventory at fresh enrollment finality

On 3a4d5a3f plus this test change, the existing ignored node test
actual_private_reward_finality_reopen_and_replay ran with wallet-inventory-test.
This feature enables the SDK native-client dev dependency for the same isolated
flow. It does not enable any consensus rule. Windows RUST_MIN_STACK was
67108864 after the default test stack overflowed. Runtime pins were the same
3102740A, C9C9DAD5 and 1B764A36 as the retained isolated run.

The four loopback services reopened their stores at identical certified heads.
At the verified H2 successor of H1, the SDK opened the installed profile and
state cache. With the applicant's signed credential and local view key,
view_existing_inventory returned exactly one output and 49,000,000,000 atoms
from the 151818-byte packet. The detached delivery recovered the same amount.
Both orders of the mixed input failed as duplicate outputs. A treasury output
label, treasury view key and stale H1 root each failed. A separate Windows
process reopened three protected keys and recovered the same amount.

Enrollment preparation 68.322 s, accepted submission through heads 40.675 s,
whole test 151.53 s. These are enrollment timings. No Classic payment,
Android acceptance, payment double-spend test or four-machine result.
The original log and private stores remain local.

- Test executable SHA256 E9F55C66ADF2722EBE7F7309D05AC5CA8F9DF95383B888D31CFC0B1388D28974
- Run log SHA256 084A2D5804970BDA997E9B873AF146A44CBECDD3DA895607CF3206D77B1144D5

### SDK NUIR08 assembly from verified AOEM outputs

EnrollmentRewardPacket::assemble accepts the exact NUIR06 request, ordered
view grants, reward frame and two recovery proofs. The application supplies
the economic pin, context and recipient authorities from authenticated state
and both verification callbacks from pinned AOEM. An arbitrary nonzero pin
does not imply an authorized domain. Validators independently derive the pin
from the founder and treasury and must have an activated proof backend.
NUIR07 remains an intermediate encoding. Admission rejects missing proofs.
The current build keeps unapproved suites disabled.

On f20d94d7 plus this change, Windows check_isolated_h2_spend_paths read the
retained signed packet at the prior run's H2 root and reproduced all 151818
bytes with the SDK. The original signed suffix remained intact. The pinned
verifiers rejected exchanged recovery proofs and a corrupt pair proof. An
empty economic pin was refused. The local protected record checksum was
recomputed for reopening. The certified root came from the separately pinned
run log. No new registration, submission or rule activation was performed.
SDK native-client also compiled without qualification features.

- Test executable SHA256 BD35BB6257A513D08A3389F7FB4A90FFF673A0812AC791E89800E0DB3EEC2742
- Assembly log SHA256 7B62B9C9A7CE47A8C7E816B85A72A3868D17CFA42354781C66A5ED6EBCB62A14
