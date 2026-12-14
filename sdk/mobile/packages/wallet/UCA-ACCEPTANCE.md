# UCA 隐私支付联合验收台账

早期基线基于 SUPERVM 隔离集成分支 research/nov-unified-sdk，钱包接线 22fc4559，AOEM 测量候选 b5c541b5。生产门禁关闭。UCA SDK 与 Wallet SDK 独立，手机宿主为 NOVOCHAT。

## 名称和验收边界（2026-12-14）

UCA（Unified Account，统一账户）是唯一正式名称。一个 UCA 身份可管理多个同型资产账户，默认账户是第一个。32-byte Asset Account 指底层资产账户标识占 32 字节。这个长度不表示身份版本、数字号码长度、公钥长度或支出权限。UCA SDK 负责身份和账户授权，Wallet SDK 负责资产交易。

本次在 SUPERVM 的 b9851277 和 AOEM 的 bced3b0d 执行 git grep -ilI -e uca32，分别命中 50 和 16 个跟踪文本文件。核查范围限这两个本地提交。当前 SUPERVM 的标题、账户说明、SDK 提示和验收文件名已统一。AOEM 只读，历史原始证据保留。

| 保留项 | 变更影响 |
| --- | --- |
| k13-uca32、k13-uca32-six-research、-Uca32、-Uca32SixResearch | Cargo 特性、构建脚本和上游调用方须一起升级 |
| uca32::open、fits_uca32_input、verify-uca32.rs、已有 AAR 文件和资源目录 | 影响 Rust 源码调用、独立验真命令、打包和运行库定位 |
| private_nov_k13::UCA32、NVK13A02、WALLET-UCA32-V2、NOV/UCA32/PARENT/V2 及研究套件域 | 决定交易封装、签名或认证父状态绑定。改动须逐套件复验 |
| 研究脚本中的固定诊断串、测试筛选名、历史报告和文件路径 | 影响负例断言、证据定位和重放。不能据此推断存在另一种账户 |

未改 JNI 导出符号、持久化键、交易字节、签名域、编号或授权规则。脚本仅改报错文案。未对既有安装包重新签名或部署。

本轮离线复测均使用 --locked --offline 和共用 Windows Rust 缓存。

- sdk/mobile/Cargo.toml 下 novovm-uca-sdk --lib 通过 7/7，覆盖首次开户消息、设备作用域、默认账户定位、H1 与代付编码。代付消息绑定不证明资产扣款。
- 根工作区 novovm-protocol 和 novovm-wallet --lib，启用 novovm-wallet/k13-uca32 及 --include-ignored，分别通过 134/134 和 2/2。协议数包含套件签名域及封装隔离用例，不与历史结果累加。
- 对照基线检查 14 个 Rust 文件的字节字符串、注释和提示文字以外的代码，以及一个 PowerShell 文件的单处报错变更。节点剩余 15 项未在命名变更中复跑。新增账户号码可解析，尚缺原生新增开户终局及换钥后使用同号支付的联合证据。

## 分阶段性能

|指标|20 字节 PKL110 历史|32 字节当前|验收条件|
|---|---:|---|---|
|纯出证热态中位数|6592.669 ms|待测|长期 ≤1 s|
|资源准备至落盘热态中位数|6767.4909 ms|待测|与 QA 独立计时|
|首次落盘|10036.3453 ms|待测|单列冷启动|
|进程峰值 RSS|435664 KiB|待测|≤0.55 GiB|
|独立节点解析验签验真|8.924 ms（交接值，待核原始记录）|待测|≤100 ms|
|MPC、原子提交、终局|未联合验收|待测|逐阶段墙钟|
|整笔支付|未联合验收|未联合验收|≤3 s|
|系统换出|曾触发保护|待测|保持 8192 页保护线|

旧版 1 冷 10 热数据来自 D:/nov-k13-profile-03/PKL110-continuity2/compare.md。后续每个设备单独记录 APK、AOEM、参数、套件及父状态版本，保留每轮时间、证明和包字节数、RSS、VmSwap 及全机换入换出增量。正常路径和 QA 负例分开。同机串行，不记录密钥、票据开口或账户标识。

## 仅限空布局

|k=13|认证槽行数|总行数|扣 11 行后余量|
|---|---:|---:|---:|
|原五槽|3270|7839|342|
|压缩五槽|2976|7545|636|
|压缩六槽|3572|8141|40|

三者均为 107 个见证列、876544 个稠密承诺系数、8192 基础域及 32768 商扩展域。行数下降不能外推手机耗时。以上空布局程序禁用真实见证。正式五槽限制不变，禁止截断。需验证真实证明、独立 VK、路径深度边界、错误根、重排及跨套件拒绝。
原始日志位于 D:/nov-k13-uca32/ 下的 layout-profile-32-slots.log、layout-probe5.log、layout-probe6.log。

## 联合交付

- 经济与原生状态 ad5766ea。6 项节点专项通过。日结预演从父状态核对完整结算摘要，缺失和不一致均拒绝。测试仅有结构向量，真实资源认证、关闭记录写入、跨年度政策、发行和终局均未接通。
- 支付恢复 14a36dee。钱包一次解包，按同一个认证头选择本地收款和找零。Wallet 主机测试 3 项通过，含旧双机包拒绝。真实密文恢复、再次消费和故障恢复待验收。
- 独立复核 f47427e4 与 22fc4559。UCA 资产账户协议测试 129 项通过。受保护端复核控制器与一次性交易签名，保留 Halo2 验真。真实设备双签、主动安全 MPC 认证份额、独立节点联合提交仍待验收。
- PKL110 为 API 35。E 回报 R11st 为 API 27，低于受保护签名入口的 API 30 要求。既有 Wallet SDK AAR 仅验真，未包含本轮钱包接线。缺少同一已有账户的授权、当前认证状态、可消费票据及密文时停止，不以临时账户替代。

本机测试日志在工作区上级目录。node-certified-close.log 对应日结改动，joint-protocol-32.log 对应协议复核，wallet-review-check.log 和 wallet-review-all.log 对应 Windows 主机钱包。三套测试范围不同，均不证明真实资产支付完成。

## 后续联合验收 · 2026-12-13

|研发线|版本|验收边界|
|---|---|---|
|原生月结|7a58c2e4|节点 6/6。通过父状态月结记录、两个历史根和认证成本复算。缺记录、错误根、政策切换、零成本、只有开户无贡献发行均拒绝。真实工作认证、成本来源、跨年度政策和发行尚未接通。|
|Wallet|50ac72f9|Windows 主机 4/4。同头恢复路径统计及旧包拒绝。尚无真实账户收款或复花。|
|MPC|f0aab066|UCA 资产账户协议 130/130。Rep4 主机预检拒绝换会话、换席、平衡篡改。旧算术仅容纳 1 NOV 费用，不得改交易适配。未验证恶意主机绕过本地检查，未运行真实四方网络。|
|AOEM|32bb6df8、49897e0f|六槽独立 VK 与 Transcript。拒绝空、错误套件和定长无效证明。Android ARM64 执行器 Release 检查通过。六槽整库链接与 FFI 分发未完成。|
|独立验真|a45d4b19|Windows Release 验真器准备 VK 用时 354.718 ms。旧双机 V1 包拒于封装。无正例，不能记作验真耗时。|
|NOVOCHAT|E 侧 40ca432c 隔离宿主回执|恢复及受保护签名回调完成 Android ARM64 锁定检查与 Kotlin 编译。未取得同一账户的当前认证头、查看钥和可消费密文。|

七槽 8737 行，八槽 9333 行，均为空布局实测。按保留 11 行计算，k=13 分别缺 556 和 1152 行。两者 k=14 稠密系数 1753088，商扩展域 65536。未改生产参数。

历史 H8 链 91129655606029 的 95 个叶中，深度 5 至 9 分别有 5、30、39、15、6 个。可达节点重新哈希，两份历史回读一致，未重验终局签名。值长 32 的候选叶为零。链 781 的 H4 不可合并。全树分布不能代替同头真实票据统计。

独立六槽宿主专用二进制 verify-uca32-six。宿主 feature six-research-verifier 转发 zkvm-executor/k13-uca32-six-research，并显式启用 k13-uca32。沿用 V2 宽度，一次性签名上下文固定为 SIX_SUITE。五槽签名不兼容，禁止自动回退。真实错误路径和父根负例仍待六槽正例。

工作区上级目录保留 node-certified-month.log、wallet-depth-test.log、joint-rep4-32.log、six-verifier-build.log、six-ready.log 与两份 six-reject 日志。AOEM 在 D:/nov-k13-uca32/ 保留 six-tag-checks.log、six-zk-android-check.log、layout-probe7.log 和 six-research-layout-8.log。

C 回读 E 宿主增量及编译交接文件，4 项 SHA-256 相符。PKL110 直接只读检查安装包，org.novochat.app.dev 的 18 个 DEX 和 org.novochat.app.walletk13qa 的 21 个 DEX 均含 AssetKeyOwner 字符串，均未发现 existingSlotStatus 方法名。未读资产槽，不能据此推断资产或密钥不存在。由 E 继续接同 UID 应用内状态查询，禁止外部导出。

## e80eb9c6 之后的隔离集成记录

* 010ba759 从已安装、获授权的五槽状态只读派生父根与费用策略摘要。node-pins.log 仅验证编码。五槽授权不能作为六槽批准。本轮交接未取得匹配当前链域及创世摘要的独立认证父状态、有效策略和可恢复票据。禁止以预演根、历史树或交易自带摘要代替。
* AOEM a3fc2d81 与 SUPERVM 8c8a34dd 单独编译 k13-uca32-six-research。使用 AONK1306、独立签名域和执行语义，保留 32 字节资产账户套件的外层封装。六槽 AAR 只向 Java 提供证明验真，出证由现有受保护 Rust 宿主调用。protocol-six.log 130/130，exec-five.log 与 exec-six.log 各 1/1，wallet-six-tests.log 4/4。没有六槽合法交易包正例。
* 1e295c8a 合入 0192a0b9。MP-SPDZ v0.4.4 同一 WSL 内四方进程接受一致输入，拒绝保总额改写、仅镜像、查询高位、同方两份改写。证据 D:/nov-k13-uca32/rep4-research/query-mirrors.log。程序仅覆盖固定 1 NOV 费用的研究算术，不可调整实际交易来匹配测试。仅验证输入一致性和算术，未验证跨机、独立票据来源或与 Halo2 同见证。Rep4 研究假设至多一方恶意。
* 649ddb45 日结预演核对供应、前日标记及累计额度，拒绝缺少额度的旧 72 字节预演游标。node-econ6.log 6/6，单政策范围，未批准跨年规则，未接通真实贡献验真或发行。

### 两份独立制品

|制品|SHA-256|实测范围|
|---|---|---|
|E 资产槽诊断 APK 180|95cfd54ef7582a138e087df6e66e95b4b0a1e44229a4a9e97c8cd03516e5cf48|PKL110 同证书覆盖安装，读回一致，DEX 有 existingSlotStatus。仅 QA UID，检查返回 UNAVAILABLE|
|C 六槽 ARM64 AAR|bc494baa13f4536132480046ff51ed9743fb183f731a081875a4809539cbac2c|已交接 From-C/uca32-six-8c8a34dd，未在上行 APK 中运行|

诊断包中仍为 e4e9642e 开头的五槽 AOEM。六槽 AAR 回读 AOEM 48003781731b7df836a1de53af21a913d7a7760814918f430cfe3817cdb1fbdf，参数 76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876。诊断结果不证明零资产或不存在密钥。

### 结构对照

67b4e74c 在主机布局探针复用 17 列，以独热门实现路径 nibble 解码。六槽仍用原门，保留 11 行。七槽与八槽探针保留 13 行。七槽和八槽均未进手机库。

|槽|k|占用行|门多项式|见证列数|见证列承诺系数|FFT 域|商扩展域|
|---|---|---:|---:|---:|---:|---:|---:|
|6|13|8141|312|107|876544|8192|32768|
|7|13|8149|349|107|876544|8192|32768|
|8|14|8661|349|107|1753088|16384|65536|

证据 D:/nov-k13-uca32/layout-probe{6,7,8}-nibble.log。布局计数不能换算为出证时间。八槽没有自动回退。完整认证路径超出套件时拒绝，保留原路径深度。

### f9266c46 签名前规格核对

在认证支付导出路径，先由原生规则校验 effect contract，再核实批准的双方宽度、输入槽数和三输出几何与编译套件一致。即便一条短路径同时能装进两个电路，也不能据此选择另一套件。仅几何匹配仍不足以证明套件获准上线。
guard-five.log 和 guard-six.log 各 5/5。打包脚本双向传错运行库、同时选择两套件、错参数均在编译前拒绝。guard.patch 已另交 E，是否编入安装包仍需核实。

### PKL110 六槽只读 APK 181 复测

E 交付的 NOVOCHAT-Wallet-k13-Six-Slot-Diagnostic-QA.apk SHA-256 为 f4d285228cc094678758cf1d32bf9af2dfbafb631f8ffecaed733f8521500047。C 复核签名证书与 180 相同，包名 org.novochat.app.walletk13qa，无 INTERNET 权限，存在 existingSlotStatus。回读包内六槽库与参数和上文匹配，钱包库 e9f3241118864514fa8f9c651fab29d3c04fa58b85c498705433610b9345926a，Rust 宿主 cdb9e26a182b14eeea2011e070d3edb465f05db7883f8369ae529c55edcd924f。

保留数据覆盖安装成功，设备 base.apk 哈希与交接一致。应用内点击检查本机资产槽，返回 QA_IDENTITY_MISSING 和 CHAIN_BINDING_MISSING。检查止于 QA 身份和链绑定，未判断密钥及票据是否存在。未访问现役应用数据。只读包未含 f9266c46，真实签名前必须另验该补丁。未执行签名、出证、独立交易验真、状态写入或联网广播。设备启动时间不计入支付成绩。

## 已有身份与原生归档接线（4368b51a 之后）

1. NOVOCHAT 保持原有本机受保护登录与挑战。f60ce72b 增加 UCA SDK native_client::review_existing_novochat，核对认证身份编号、已登录身份、原设备两种用途的授权及同一高度与根下的 32 字节默认账户。缺失或过期即返回错误。禁止自动开户、换机或签发。此读取不证明设备持钥。
2. f0e4ac67 只读打开已安装域下的分离归档。read_included_private_payment_packet 在本地认证头范围内核对候选、原始有序交易、回执、父状态、消费记录及恢复摘要。交易包含性不授予支出权，不替代正式重放或独立密码学验证。
3. 669c5d55 Wallet SDK native::funding::recover_existing_archive_slot 接收本机现有账户、同链同根、查看凭证与受保护查看材料，按 (区块高度, 从零起的交易序号, 从零起的输出序号) 恢复。检查当前资产控制钥和授权代次、查看公钥和 Nullifier 密钥承诺、真实成员路径及未花状态。头变化就拒绝。保留完整深度，超规格不得签名。调用前仍要求宿主已完成登录，输出索引不可推测收款角色。
4. e49d89a8 C 验真器使用独立的六槽父状态摘要域 NOV/UCA32/PARENT/SIX-RESEARCH/V1。read_six_research_verifier_pins 只接受已授权的六槽规则，五槽接口不变。未获取认证父状态时不得自行生成 pin。Windows 二进制 A6709CB1B03CBBD37747611BB4A41199BEBC3F66A934ACBEB72C62A13A691710 仅执行 --prepare-only，payment_verified=false。
5. 1a57146f 预演内保留有序加密恢复正文并校验上下文，未签发、未落账、不能为当前用户提供可花票据。398fa828 为 Rep4 主机侧增加原生摘要复算，单机四进程、无签发。
6. AOEM 179d1b8a 静态检查 APK 181，宿主未检出六槽出证语义和结果标识。7ec30dd7 八槽空布局 8085 行、107 见证列、17 固定列、362 门多项式；未进入手机。E 已收到 existing.patch 与 guard.patch，实际使用须以新 APK 和设备回读为准。

本地日志位于工作区上级目录。uca-existing.log 8/8，archive-wallet-six.log 5/5，existing-node-regression.log 9/9，existing-vk-ready.log 仅制钥准备。WSL 证据 D:/nov-k13-uca32/rep4-research/unsigned-host.log 3/3。以上均未使用真实用户密钥，未验收已登录账户恢复正例、三输出出证、交易验真或多机提交。

## PKL110 钱包页 182 与独立认证状态读取

- E 隔离 APK 182，SHA-256 acd590aa15e061f9a917d58950f27b2c6d4a7ce9da022a1d89a283d9a6ebbf5e。C 核对签名、无 INTERNET、覆盖安装及 base.apk 回读。钱包页点击检查返回 QA_IDENTITY_MISSING 和 CHAIN_BINDING_MISSING。未读取现役。apk182-audit.log 显示 AAR、库及参数匹配，宿主仍缺两个出证标识。禁止用此包作真实签名验收。
- C 六槽独立验真器开发构建 SHA-256 1df73d7309102f67c4123476becf771dc38c588a0fab6701e53e74336b92144a。certified-vk.log 仅准备 VK，certified-missing-profile.log 缺 NOV_LOCAL_K13_PROFILE 时拒绝。未取得合法隔离链输入、真实三输出包或验真成绩。
- bfbbb87c 首张票据预演回读、归档和状态专项 first-note-regression.log 10/10。61024605 和 891d5b39 的 Rep4 主机核验在 WSL 五槽及六槽分别 5/5，无签发回环，不代表多机主动安全或真实资产准入。AOEM 88a5aa7d 为约束测试，未切换随包库。

## 2026-12-13 独立离线六槽向量

仅在 Windows CPU 运行。测试链域 0x5553413332544553，独立创世摘要，随机一次性测试密钥。无真实账户、获准账本、手机签名、资产准入或提交。输入 111 个原子单位，收款 100，找零 9，费用 2。使用原生 Patricia 实现真实构造六层路径，完整保留路径。测试专用代码按 Wallet 协议编码帧，不计作 Android SDK 入口验收。

1. 使用 Wallet 的 offline_six 集成测试，启用 native-client、k13-uca32-six-research、k13-android-offline，显式运行 ignored 测试。NOVOVM_AOEM_TEST_LIBRARY 指向已固定 SHA-256 的 Windows 密码库。NOV_OFFLINE_VECTOR 指向新的私有本机目录。six.frame 含一次性测试查看种子与开口，禁止提交或共享。
2. 按 AOEM ae532116 的 tools/aoem-six-vector/README.md 以 prove-test-vector、verify 两进程运行，输出命名为 six.proof 和 six.header。比较 six.header 与 header.bin。出证器使用 CPU 研究实现，未采用 Android 固定访存排程。
3. Windows 独立工具 sdk/mobile/android/verify-six-vector.rs 用六槽 zkvm-executor、novovm-protocol、novovm-aoem-crypto、sha2、anyhow 构建。调用 verify-six-vector assemble DLL PARAMS DIR，再只复制 header.bin 和 offline-only.nvnpay 到空目录，调用 verify-six-vector read DLL PARAMS DIR。两次都执行签名、证明和八项拒绝测试。本工具不得作为认证父状态验证器，正式门禁不引用此工具。

首次公开头 C5A950402633CBFC480BE0D6FFB593427B8D10659903DBA05CC38BAA7908C580。交易包 EE2442C320FC391FA7FA069ED7119972A04FFB01D3DCF51474367A772832B2F1，34,708 B，证明 28,640 B。独立开发构建 1A201147928A363CEB78ED769CA325DBB455956255BC6B1D24295ABFC06DFF9B 重新解析验签验真 64.761 ms，纯验真 64.598 ms，未计 VK 准备和文件读取。与下表不同构建。

锁定同一 AOEM Windows release 工具、同一测试帧的三次额外独立进程复测。同期有其他编译活动，不能作为无争用性能结论。单位 ms。

|轮次|制钥准备|纯出证|含准备和写证明|纯验真|
|---|---:|---:|---:|---:|
|1|554.994|1396.322|1956.132|11.098|
|2|580.725|1388.826|1975.974|10.906|
|3|566.957|1493.362|2065.106|11.462|

edb31d2c 增加同根发行来源和顺序槽校验，缺来源的票据与密文拒绝，原生专项 alloc12.log 13/13。预演记录含角色与关联，未经隐私审查禁止公开。da6376c5 在 WSL 四进程故障注入，6 组算术拒绝及 1 组跨会话本地预留拒绝，未签发。尚无真实多机独立认证及全网防双花结论。

第二份独立随机向量在出证前解密校验输入及收款、找零、费用，四次错误查看钥均拒绝。纯出证 2803.156 ms，独立验真 8.856 ms，输出 34,708 B，SHA-256 7999BE5BEA405E88B307E4049C23D7CCF0C85BB18E8F186ACCB63A7EE2203A3B。把第一份 proof 放入第二份签名及输出中，独立验真拒绝且未写交易包。frame-six-recovery.log、source-wallet-all.log 和 D:/nov-k13-uca32/offline-vector-recovery 下的日志只覆盖离线数学与编码。未测终局收款或复花。

## PKL110 隔离钱包 183

C 复核 E 的 APK、同签名证书、隔离包名及无 INTERNET 权限，保留数据安装成功。手机回读 base.apk 的 SHA-256 为 276681db1ed6f2e9eca5375820e979875d3c67dd3bef55862f6ffb03ad82328e。apk183-audit.log 核对随包 AOEM、Wallet 及参数，interop 为 657dfefeab4be9c831e69f6cb41f77bee606a2ef8610e5fbe8e22a1cb16ca836，两个六槽出证标识均存在。

应用内实际操作。已有身份检查返回 QA_IDENTITY_MISSING 和 CHAIN_BINDING_MISSING。点击导出显示“本机没有已审核的受保护付款上下文。请先检查已有身份与资产槽。” 未获得支付签名、手机证明或交易包。不得将启动时长或上述拒绝当作手机性能。新发行来源补丁的应用情况须另核对。UCA 会话确认 B/C H17 仅供网络联调，无新增获准支付域和首张发行归档。

## 2026-12-13 PKL110 随包六槽库独立离线复测

冻结上表 Windows 三轮中位数，纯出证 1396.322 ms，独立验真 11.098 ms。PKL110 使用 QA 183 包内提取的原库，在独立 Android shell 进程调用 102/101。测量排除 Activity、登录、签名、钱包准备、交易封装、MPC 和共识。测试私有向量仅供本地，不交付、不进 APK。主机端只用同一向量的公开头、一次性测试签名和恢复密文组包。手机未签名。

|阶段|冷态 ms|后十轮中位数 ms|
|---|---:|---:|
|参数、VK、PK、固定缓存合计|5420.370|0|
|纯出证|6996.708|6764.521|
|加载库、调用至写完裸证明|12568.012|6765.017|
|手机验真调用|2639.074|102.249|
|C 端独立纯验真，逐次启动，按手机轮次分组|12.064|11.735|

热态纯出证范围 6641.084–6864.856 ms。置换 1826.637、见证 MSM 1576.922、商计算 1505.254、IPA 1066.451 ms 为各自中位数，不累加估计总耗时。先研究置换和 MSM。首次尝试约 10.26 秒换入 5、换出 8835 页，触发保护。静置后重新开始，452 次采样最大 HWM 193424 KiB，进程 VmSwap 0，全机换入 281、换出 1710 页。仅一轮连续测试通过。

复现需 NDK 28.2.13676358 的 clang --target=aarch64-linux-android30 -O2 -Wall -Werror offline-six-qa.c -ldl -o six-qa。仅在专用 0700 目录放入 run-offline-six.ps1 固定的四个文件，先核对 APK 与设备，使用 PowerShell 7 传入 -Serial 和全新 -Evidence 目录。首轮运行用等效内联命令，脚本仅做语法检查。逐轮回读并比对证明摘要，C 端在 pkl-N 执行独立验真和 assemble。AOEM 重编译后统一使用 SHA256 6B69F6771865AA6A3E45A656C0B0168916E20BB66194E271501F317C55A18B74，首轮重验日志 recheck.log。11 份 28640 B 证明和 34708 B 离线包均通过，每份拒绝 12 项证明变异及 8 项包级变异。运行 summarize-offline-six.py D:/nov-k13-uca32/mobile-six-183 复算。该目录 qualification.sha256 清单摘要 47B7B1D5D99BC2AD1E146A7DF87C902345EBFF97D51C65A9A2A2EAA0C88C1B83。已移除手机临时目录。

## 两笔连续离线支出与边界

D:/nov-k13-uca32/offline-vector-pair 与 respend 两笔均为随机测试账户，见 frame-six-pair.log。111 分为 100、9、2。解密首项 100，用接收方重新签署并分为 50、49、1。按协议独立复核，错误控制钥拒绝，两次更新 Patricia 状态并序列化后重读，重锚重放均因 Nullifier 拒绝。没有持久节点重启或真实终局。若第二次路径超限，仅报告完整深度，禁止裁剪或回退。

本次两条路径均为六层。Windows 分别真实出证 1443.620 和 1484.410 ms，独立验真 11.292 和 11.623 ms。分别用 assemble/read、assemble-respend/read-respend 显式固定离线锚，read 目录只给公开头和交易包。双向交换证明均验真失败且未输出包。离线验证器不认证账本，状态更新属于测试重演，不证明 MPC 或真实审批已完成。

d05b5cad 原生专项 alloc14.log 15/15，隐藏来源显式角色与排名，仍需审计公开顺序与已知奖励档位的关联、贡献受益人授权和原子发行。a517fac6 的 Rep4 边界见 research/uca-account-payment/mpc/U32Q.md。AOEM 9c72b8a8 十层仅布局研究，未替换手机库。

E 回执 E-confirmed-blockers-and-opaque-reader.txt 证实新恢复读端 ARM64 联编，未更新已装 183。正式恢复仍需获准支付域与独立信任锚、终局父状态、同一已有 UCA 的未花发行输出与恢复归档、原 UID 持钥宿主经登录与设备授权复核提供查看凭证及已审核意图。禁止借用 H17、复制密钥、重开账户或从余额构造票据。

## 2026-12-13 十层独立手机验收与接线边界

保留 ef860471 六槽基线。十层 k=13 用独立 Android ARM64 Release FFI 和离线向量，未切换 NOVOCHAT 或 Wallet 默认套件。库 SHA-256 b80ac2d15e8c85322472d999fd07eb08f97ae3657fcc344bd4311d41e0995dae。C 本地 aoem-ten/pkl-e/summary.json SHA-256 c0030c3f5b76a8b99dce672d0d83af86cafaddcd785be8c560b24ad270cebdb5。

PKL110 冷调用 12077.924 ms，十轮热态中位纯出证 7209.428 ms、FFI 7209.491 ms、手机验真调用 98.392 ms、C 独立纯验真 11.6545 ms。11 个不同摘要的 29408 B 证明分别通过，逐份拒绝交易、根、Nullifier、三输出、费用、六槽配置、损坏、截断共 110 项。两次触发全机保护，第三次熄屏静置后完成。成功组 471 次采样 HWM 196700 KiB、进程 VmSwap 0、全机换入 5494 页换出 0 页。保留 8192 页门限，稳定性未通过。

置换、商、见证 MSM、IPA 热中位分别为 2139.732、1736.018、1409.306、1135.082 ms。六槽与十层的采样来自不同窗口，先对置换和商的访存、FFT 列与分区做同机配对，不由行数推算时间。以上均不含真实账户授权、支付包导出、MPC 或共识。

2c5b3b09 原生 private_ 范围 14 项通过，默认忽略的一项另用固定摘要 AOEM 执行通过。该项仅用临时测试钥签查看声明。2aa93e27 的 Rep4 TLS 与残留检查仍属本机隔离范围。真实支付仍要求获准同域终局根、合法未花输出与恢复密文、原持钥宿主以及多机独立准入。未发行或迁移资产。
