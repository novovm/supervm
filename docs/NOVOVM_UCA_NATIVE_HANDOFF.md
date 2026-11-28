# NOVOVM 原生 UCA 节点交接

validator-C 维护 SUPERVM `main` 的开户和应用授权节点入口。开户是 UCA 根身份注册，资产账户开户和花费授权沿各自已有契约。NOVOCHAT 与 ASAS 继续分别验证设备持钥，以及同一可信发布状态上的当前权限。

## 注册提交和查询

使用与客户端固定链域一致的 ML-DSA-65 根钥签署 `UcaRegistrationIntentV1`。意图包含 `chain_id`、`genesis`、`identity`、`primary_key_ref`、`valid_from_height` 和 `valid_until_height`。高度下界包含，上界排除。签名及签名上下文随原生 `NUIR` 请求验证。

```powershell
novovm-native-client client-config.json submit-registration request.nuir
novovm-native-client client-config.json registration-status request.nuir
```

SDK 使用 `NativeApplicationClient::prepare_uca_registration`，状态读取使用 `Query::UcaRegistration { request_hash }`。请求哈希是完整签名文件的 SHA-256。超时重试用原始签名文件创建新的传输请求。传输层 `Delivered` 表示节点侧收到对象，客户端继续查询开户状态。

| 原生查询结果 | 含义 |
| --- | --- |
| `Received` | 当前询问的节点将该签名请求保留在内存队列。 |
| `Verified` | 节点完成了一次签验和父状态执行检查。仍等待共识与发布。 |
| `RetryQueueFull` | 节点的 16 个在途槽已占满。本次未排队。在有效期内退避后重试原请求。 |
| `RetryVerification` | 父状态执行检查失败或执行所有者当前不可用。先查询当前身份和高度。对于原签名仍有效的临时失败，退避后用同一文件重试。 |
| `OutsideValidityWindow` | 节点当前候选高度超出签名窗口。客户端根据当前高度判断继续等待或重新签署。 |
| `IdentityAlreadyRegistered` | 签名不同的同一身份申请在节点队列内竞争，其中一份已发布。查询链上的当前 UCA 身份。 |
| `Finalized { height, block_hash }` | 节点从通过校验的已发布归档索引到该请求。 |
| `NotRecent` | 节点未保留该请求的状态。查询链上的身份和当前高度，再决定重试。 |

被询问节点通过认证会话返回它观察到的发布详情。终局证明由客户端独立核验。近期结果投影有界，冷启动从原归档重建已发布记录。应用可用 `Query::UcaIdentity { chain_id, genesis, identity }` 读取当前身份，获得发布高度、状态根、身份状态和根钥引用。队列在途及退避提示只属于服务该请求的节点。共识候选沿原生 V5/V6 业务规则，每个区块最多执行一笔开户。开户请求不获得资产花费权限。

## 客户端接入契约

NOVOCHAT 首装登录和注册、ASAS 端的授权接入、ACODE 用户端接入都要使用同一个 UCA 身份。UCA 是身份。NOVOCHAT 的联系人、通信钥和消息加密，ASAS 的服务授权，以及 ACODE 的项目和工具审批各有独立用途。客户端可以据以下接口实现状态机和界面。正式接入的验收还要求后文的终局证明和真机闭环。

| 操作 | 现有原生接口 | 客户端验收条件 |
| --- | --- | --- |
| 本地创建 | `UcaRegistrationIntentV1` 和 `AoemExecFacade::sign_uca_registration_v1`。新注册身份为 `uca:` 加根公钥引用的小写十六进制。 | 在本机受保护地创建或恢复 ML-DSA-65 根钥，另建设备用途钥。根钥用于身份及授权管理。 |
| 提交及重试 | `NativeApplicationClient::prepare_uca_registration`，随后用 `Query::UcaRegistration` 按签名原文的 SHA-256 查询。 | 在等待期间持久保存原签名请求及哈希。传输超时、换入口、进程重启都沿用同一签名原文。过了签名窗口先核对身份状态，再决定是否重签。 |
| 确认注册或恢复已有身份 | `Query::UcaIdentity` 按固定链域和 UCA 查询。 | 独立核验终局根上的 Active 状态及本地根钥引用。普通设备登录优先使用已有授权的设备钥。恢复原根钥用于重获管理权，已有身份沿原身份继续。 |
| 授权、撤销及换机 | `prepare_application_grants`，按 `command_id` 查询 `UcaApplicationCommand`，按完整选择器查询 `UcaApplicationGrant`。 | 独立核验同一终局状态的授权详情。首次授权预期代次用 0。更新、撤销及换机使用已核验的当前代次。换机要核对同一根上的旧设备撤销、新设备生效。 |
| 持钥登录 | ASAS 已有 [原生会话挑战](../plugins/asas/service/docs/UCA-LOGIN.md)。共享授权元数据由 `ApplicationGrantViewV1::permits_device_at_observed_height` 检查。 | 会话接收方核对本端预期的链域、UCA、应用、服务、设备、授权代次，并核验独立终局证明及设备对一次性挑战的签名。设备公钥派生的用途引用必须与授权一致。 |

- 当前返回的 `Finalized` 是节点从其发布记录给出的状态。与 `UcaIdentity`、`UcaApplicationGrant` 一样，用于查询和提示。客户端应保留“等待证明”的状态，直到获得自身可以核验的证据。节点回报和传输超时都可作为换路径或退避信号。
- 新设备若没有授权，须由 UCA 根钥签署相应设备授权。持有设备钥只证明设备控制权。系统生物识别可解锁本机受保护的钥匙，当前节点契约没有规定跨平台助记词派生或根钥恢复格式。需要跨平台恢复原身份时，必须复用同一已验证的根钥恢复规则。
- NOVOCHAT 客户端使用自己的应用和服务标识，设备钥须绑定到实际通信会话的持钥身份。ASAS/ACODE 使用原 ASAS 选择器和会话挑战。服务端和客户端须各自固定用途，不能把对方提交的用途标识作为本地信任策略。引擎凭据和项目授权留在各自的原所有者处。
- 现有 ASAS 查询适配器在固定节点上核对同一发布头和回滚边界。它可以联调选择器、设备挑战与撤销处理。正式接入的授权决策要由下面的独立验证链路承接。NOVOCHAT、ASAS、ACODE 的客户端产品接入分别验收。

## 终局证明与发布条件

原链终局证明路径继续适用。AOEM 的产品集成遵循 [统一代数语义](https://github.com/AOEM-Core/AOEM/blob/89414f921edf002a6fa672e44e60cbf83487a51e/docs/ffi/AOEM-UNIFIED-ALGEBRAIC-SEMANTIC-SURFACE-2026-06-13.md)。正式 UCA 原生证明关系与独立验证尚未交付。AOEM Windows 候选源版本 89414f92 已包含 [停用旧私有成员证明的修复](https://github.com/AOEM-Core/AOEM/commit/1377cd1e7c1d43a4bf81cb16a169319772cf3e84)。UCA 必须使用与原生 SHA-256 Patricia 状态承诺及授权规则一致的可独立验证证明关系。以下是接入必须满足的条件。

1. L2 在原 UCA 执行和状态承诺上生成证明。注册证明至少绑定被验证的链域、终局状态根和所需的身份声明。设备授权证明还必须约束授权用途、设备持钥引用、代次、有效窗口、撤销和身份有效状态。应用选择器的公开字段由所需的披露策略决定。需要隐藏的身份或授权数据留作见证，生产端不得通过返回原始身份记录或其他状态叶替代隐私证明。
2. L1 最终性验证复用原链信任锚、有效验证者集合、区块头和最终性证书。客户端核验得到的状态根必须与应用证明绑定的根完全一致。证书须沿已有链规则验证。取证节点、转发节点和挑战发起方均可更换。
3. L3 使用原 NOVONET 承载证明对象。L4 在本地从固定信任锚验证终局状态，再验证 UCA 声明和设备挑战。验证方分别检查错误链域、错误根、错误用途或设备、旧代次、撤销、挑战重放和证据篡改。结果必须区分证据不可用和授权未通过，并在权限判定时拒绝两种情况。
4. 离线可验证证据在锚定高度的有效性。登录或续期还要满足本地信任策略规定的新鲜度并保持已验终局高度不回退。一旦无法取得足够新的独立证据，就暂停要求当前授权的操作。已下载的旧证明不能判断其后发生的撤销。
5. 发布测试须用实际 AOEM 和原链隔离验证：同根证明可从不同提供者取得并离线验真，注册、授权、撤销和换机分别有可复核结果。使用真实客户端验收新身份注册、已有身份登录、换机及旧设备拒绝。并发吞吐单独按稳定负载统计终局成功量、延迟、背压与故障恢复。现行每区块一笔注册与 16 个本地在途槽是当前实现约束，前述隔离结果用于验证正确性和恢复。


## UCA 便携证明隔离记录

本节的 `prove-uca-authority` 和 `verify-uca-authority` 当前绑定 RISC Zero 回执。它们用于验证终局、应用语句与传输边界。NOVOCHAT、ASAS、ACODE 的正式注册和登录暂不采用此回执。AOEM 既有 Halo2 自动优先级只作用于旧兼容入口。当前 Halo2 电路覆盖摘要累加，GPU 主要参与预处理。统一语义的 `compute.zk.resident_proof_v1` 当前配置只支持公开信封诊断。正式方案优先在统一语义内评估并开发原生专用电路，保留原链终局锚，要求输出可携带证明及独立验证结果。

`novovm-native-client` 从原 NOVONET 同步所得的客户端头和状态节点缓存生成 UCA 证明。证明对象采用 `NVUCAP01` 格式，内容为一个原链终局头和一个 AOEM `AORCP002` 回执。RISC0 guest 复用主线身份和授权读取、Patricia SHA-256 路径核验及原授权规则，回执公开输出只绑定语句摘要。身份记录和状态见证留在证明端。

证明请求由依赖方构造并保管，含 `height`、`max_age_ms`、经审核构建的八个 `image_id` 字和 `claim`。注册语句 `Registration` 接收自己的原始 `UcaRegistrationIntentV1`。它证明该签名意图的摘要对应当前有效的原生注册身份，注册签名文件 SHA-256 仍用于提交回执索引。设备授权语句 `DeviceGrant` 接收完整 `selector` 和正数 `revision`，证明该授权在选定终局根上有效。设备签名、公钥引用及会话挑战由各应用另行验证。

```text
novovm-native-client <installed-profile.json> prove-uca-authority <profile-sha256> <review.json> <review-sha256> <trusted-guest.bin> <proof.nvucap>
novovm-native-client <installed-profile.json> verify-uca-authority <profile-sha256> <review.json> <review-sha256> <proof.nvucap>
```

- 生成端先用现有 `sync-state` 建立本机缓存。验证端只需要已核验的前序头，跨高度的既有头缺口由 `sync-chain` 补齐。可从不同服务取得这些内容，供给端的查询响应不建立 UCA 授权。
- 应用使用 `prepare_uca_authority_transfer` 把证明对象交给已有的 NOVONET 应用 lane，通过原 `NativeObjectLink` 发送。重组完成后调用 `verify_transferred_uca_authority` 独立验证。已有其它应用载体也可以交付原样字节，通过 `verify_uca_authority_object` 验真。传输上限同时受该 lane 和 `MAX_UCA_AUTHORITY_PROOF_BYTES` 约束。路由、接收顺序和发送者身份不进入证明信任根。NOVOCHAT、ASAS、ACODE 的载体接线和多端收件仍须分别验收。
- 验证端按自身固定的链域、验证者和父锚验证终局头，再用自身预期语句和 image ID 核验 AOEM 回执。它拒绝过期或未来的块时间、超出本地新鲜度窗口的头、低于本地已知终局高度的证明，以及错根、错域、篡改的回执。验证无需联网、状态见证、私钥或 guest 可执行文件。离线期间发生的撤销须通过新的可信终局头发现。
- 隔离环境通过审核的 guest 构建与实际 AOEM 证明后才可签收。RISC0 Composite 回执的隐私边界沿用现有 [RISC0 安全模型与 NOV 证明说明](../runtime/proofs/nov-transfer/README.md#精确范围)。各目标平台的实际后端、程序 ID、回执大小、时延和撤销策略须在启用正式登录前验证。当前 Windows FULLMAX 的便携 RISC0 后端和手机离线验真仍待资格验证。

2026-11-29 Windows 隔离结果。原四验证者用真实 ML-DSA-65 终局头认证高度 2 的注册根和高度 4 的换机根。原生证明关系接受获胜注册意图和新设备授权，拒绝冲突意图、撤销设备、错误根、截断和篡改的见证。定向用例通过，运行 31.95 秒。Windows Client 构建及命令入口检查通过。同期 AOEM FULLMAX DLL 的便携验证入口返回后端不可用（-5），本轮这两条终局关系的验真结果不包含实际 AOEM 回执。

## 原链激活前置

在原创世与原验证者集合上取得共同已发布父锚，独立验证完整头证明、父区块、决策承诺、状态根、回执承诺和状态版本。使用对应候选对同一激活高度和业务指纹生成评审载荷，按原验证者集合签名权重取得所需原签名审批。为每个验证者准备同源节点与匹配 AOEM，确认原库恢复、签票继续及相同激活配置，再按获准窗口切换。同一激活高度前，旧配置继续执行此前业务规则。

## Windows 隔离实测

执行 `cargo test --locked -p novovm-node --lib actual_native_v2_existing_chain_uca_activation -- --ignored --nocapture --test-threads=1`。四个原生验证者实例在一台 Windows 主机的一个测试进程中运行，使用各自的 RocksDB、验证者钥和实际 localhost NovoRUDP/ML-DSA-65 路径。四个入口客户端持有独立的传输钥。使用 Rust 1.94.0、`RUST_MIN_STACK=33554432`，`NOVOVM_AOEM_DLL` 和 `NOVOVM_AOEM_TEST_LIBRARY` 都指向仓库 Windows 测试候选 `artifacts/runtime-candidates/native-transport-mldsa65-20261103/windows/aoem_ffi.dll`。

- 17 笔独立申请，1 笔首次饱和，退避重试后 17 笔确认。满队列时重发一份在途签名保持原请求状态，并得到同一份最终回执。发布高度 5 至 21。按首轮提交开始到已发布查询答复计时，P50 13,831 毫秒、P95 17,649 毫秒，17 笔合计 0.952 笔/秒，包含停提议者和排队时间。
- 高度 5 暂停验证者索引 3 的第 0 轮提议者，保留其余 3 个验证者。索引 0 接任第 1 轮，原提议者未恢复前其余验证者发布了高度 5。原提议者恢复后四个存储在高度 21 对齐发布头。冷重开后四个验证者返回相同链头和同一原始请求回执。
- 同身份两份不同签名申请同时入队，只有一份在高度 2 发布，另一份返回 `IdentityAlreadyRegistered`。高度 22 拒绝以 22 为排除上界的原签名。
- 定向查询协议 25 项通过。隔离用例 1 项通过，耗时 26.64 秒。首轮失败由测试名称格式误带 `0x` 引起，根钥校验按原规则拒绝，修正后重跑通过。

AOEM DLL SHA-256 `1b764a36c1f782425237d40446d4ea827f56a66fb341b870855d84c15acdce50`。本次测试运行文件 SHA-256 `8ab88a9afc17e782b1a231622066e1df6350fa244cef0ba7de5edd88be401513`。本地完整测试 stdout/stderr 文件 SHA-256 `0289858ad0026aaac86d37c24ded8e0e20dfd87e6fa8dd8de53b66c0dfd0b88c`。逐请求原始测试输出见 [注册隔离测试记录](../artifacts/audit/native-uca-registration-20261128/registration-observations.txt)。编译时同一工作区保留了其他会话进行中的改动，测试文件摘要仅标识本次运行的产物。原链现役实例及其库未参与本次实测。

## 应用授权、撤销与原子换机

`NativeApplicationClient::prepare_application_grants` 提交根钥签署的 `SignedApplicationGrantV1`。每个授权范围由 `chain_id`、`genesis`、UCA `identity`、`application`、`service`、`device` 共同确定。命令同时绑定根钥引用、预期授权代次和命令有效高度。应用使用自己的固定用途标识和服务标识，使用设备通信公钥对应的用途钥引用。

- `Authorize` 建立或按预期代次更新一项授权，记录起效和到期高度。`Revoke` 按预期代次写入撤销记录。
- `ReplaceDevice` 由 `ApplicationGrantIntentV1::into_device_replacement(new_device, new_device_expected_revision)` 生成。原选择器指定旧设备，原预期代次约束旧授权。另两项字段固定新设备和新授权代次。新设备的授权必须在执行高度可生效。节点按同一发布父根检查两项代次，成功后在同一状态变更中撤销旧设备并授权新设备。任何一项失败时这条命令无状态变更。
- `Query::UcaApplicationCommand { command_id }` 可返回 `Received`、`Rejected`、`NotRecent` 或 `Finalized { receipt, height, block_hash, state_root }`。ID 由 `ApplicationGrantIntentV1::command_id()` 计算。发布回执含旧设备授权 ID、签发者、前后代次、撤销标记及原授权窗口。命令中的新设备授权用其新选择器读取。在两次授权查询中核对相同已发布高度与状态根。
- `Query::UcaApplicationGrant { selector }` 读取当前发布状态，返回 `Pending`、`IdentityMissing`、`Missing` 或 `Present`。存在时含授权代次、撤销、授权窗口、身份状态、签发钥引用及当前身份根钥引用。ASAS、NOVOCHAT 将此读取绑定到已验证的链域和可信当前发布状态，再独立验证对应设备对会话挑战的签名。

```powershell
novovm-native-client client-config.json submit-application replacement.nuap
novovm-native-client client-config.json application-status replacement.nuap
```

原子换机使用独立的 V6 业务指纹，需要当前节点候选及对共同原链父锚的 V6 审批。以前证书绑定的 V5 仍按原业务规则验证，V5 审批签名不能用于 V6。现有评审入口针对原始 V3/V4 规则的认证父锚。如果目标链已激活 V5，继续升级前需提供接续已激活业务历史的后续变更流程。线程内的四验证者和 ASAS 组件测试证据分别对应节点发布与设备挑战，手机系统解锁和跨机登录由联调方取得真机记录。

### V6 节点隔离结果

使用同一条 `actual_native_v2_existing_chain_uca_activation` 命令，改用已核对 Windows FULLMAX 发行输入的 AOEM DLL。库摘要为 `f9e8ded21753dfd32573de7bf66da8a785120444e810ba9fa865bfa4d639fcaa`，测试程序摘要为 `92b699094ed03afb5db0d61b78b66960f356bf0777983b77ce0a754f60ebb3bd`。测试 1 项通过，耗时 33.08 秒。

- 原库在共同认证父锚上启用 V6。高度 4 的单笔换机在四个独立库同根发布。旧设备授权代次从 1 更新为 2 并撤销，新设备代次 1 生效。错误目标代次先被拒绝并保持原授权和原头，随后同一旧授权的第二份换机申请也被拒绝，竞争目标仍缺失。
- 换机命令 `2a2e1baae90604112036282b850253e4b6d9bde3e88d19745c6144e5da5a79f0`，区块 `2d010aca6d8d92a8e253738fa71573d0d50bd9a7a72bc54e806f55e89c56a623`，状态根 `825a5a15aca63b5841b13c459345781b3897d734c1e287fcc3f637112a5ebfa4`。四库冷恢复后按同一命令 ID 读回相同回执，新旧设备授权仍符合预期。
- V6 下重复通过 17/17 并发开户与饱和重试，高度 5 的第 0 轮索引 3 提议者暂停后，由索引 2 在第 1 轮接任。授权协议与其他协议单测 98 项、原子状态与冷恢复组件 1 项、V5/V6 激活证书边界 1 项通过。V5 审批在给定原规则下仍可验证，尝试以同一签名替换 V6 业务指纹时被拒绝。

完整 V6 测试日志 SHA-256 `8487db2446df4b0e1fb6fa2c6a5390abe08a6e101799fd0b474672bac576f4b6`。提取的原始测试结果见 [换机与开户隔离记录](../artifacts/audit/native-uca-registration-20261128/replacement-observations.txt)。原链使用 `novovmctl native-business-activation` 的 `prepare`、`approve`、`assemble` 核对和审批同一主题 SHA-256。现役部署及真机登录需要各自的验收窗口。

### 兼容与 ASAS 组件复验

- `cargo test --locked -p novovm-node --lib actual_native_uca_application_publication_and_cold_recovery -- --ignored --nocapture --test-threads=1` 所选用例以同一测试程序直接执行，耗时 62.79 秒。原 V4 授权、资产花费、未来 nonce 不阻塞撤销、冷恢复及重新授权通过，随后沿同一测试链由 V4 切换 V6 并完成换机。保留原 V5 审批的单测覆盖与这条 V4→V6 隔离用例分别记录。
- `cargo test --locked --target x86_64-pc-windows-msvc --release -p novovm-relay --lib --features iroh-transport,tls-transport actual_mldsa_device_login_and_revocation_gate -- --ignored --nocapture --test-threads=1` 通过，耗时 0.64 秒。使用同一 FULLMAX AOEM、真实 ML-DSA 挑战和 localhost UDP，覆盖切换前新设备无权、切换后新设备可登录、旧会话与重登被拒。授权读数由 ASAS 测试夹具提供。实际设备登录和系统解锁仍需联调方取得证据。
